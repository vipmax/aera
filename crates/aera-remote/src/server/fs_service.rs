//! Server-side remote project filesystem operations (`FsStat`, `FsReadDirsBatch`, `FsReadFile`,
//! `FsWriteFile`, `FsCreateFile`, `FsCreateDir`, `FsRename`, `FsMove`, `FsTrash`).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
#[cfg(not(target_os = "macos"))]
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use sha2::{Digest as _, Sha256};

use crate::fs_filter::{IgnoreMatcher, find_ignore_root, is_hidden_dotfile, normalize_rel_path};
use crate::protocol::FILE_CHUNK_SIZE;
use crate::protocol::rpc::{RemoteDirEntry, RemoteDirListing, RemoteError, RemoteErrorCode};
use crate::server::profile_store::sha256_file_with_buf;

/// Default hard cap for single file reads/writes over RPC (32 MiB).
pub const MAX_FS_TRANSFER_BYTES: u64 = 32 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 4096;

#[derive(Debug, Clone)]
pub struct RemoteFsService {
    remote_home: String,
}

#[derive(Debug)]
pub struct ActiveFsUpload {
    pub target_path: PathBuf,
    pub temp_path: PathBuf,
    pub expected_sha256: Option<[u8; 32]>,
    pub expected_bytes: u64,
    pub written_bytes: u64,
    pub hasher: Sha256,
    pub temp_file: std::fs::File,
}

impl ActiveFsUpload {
    pub fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), RemoteError> {
        let next_total = self.written_bytes.saturating_add(chunk.len() as u64);
        if next_total > self.expected_bytes || next_total > MAX_FS_TRANSFER_BYTES {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!(
                    "file upload chunk overflow for {}: {} > {}",
                    self.target_path.display(),
                    next_total,
                    self.expected_bytes
                ),
            ));
        }
        self.temp_file.write_all(chunk).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed writing temp file: {err}"),
            )
        })?;
        self.hasher.update(chunk);
        self.written_bytes = next_total;
        Ok(())
    }

    pub fn finish(mut self) -> Result<[u8; 32], RemoteError> {
        if self.written_bytes != self.expected_bytes {
            let _ = fs::remove_file(&self.temp_path);
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!(
                    "file upload size mismatch for {}: got {}, expected {}",
                    self.target_path.display(),
                    self.written_bytes,
                    self.expected_bytes
                ),
            ));
        }

        if let Err(err) = self.temp_file.flush() {
            let _ = fs::remove_file(&self.temp_path);
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed flushing uploaded file: {err}"),
            ));
        }
        if let Err(err) = self.temp_file.sync_all() {
            let _ = fs::remove_file(&self.temp_path);
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed syncing uploaded file: {err}"),
            ));
        }
        drop(self.temp_file);

        // Re-verify optimistic lock right before atomic rename to prevent TOCTOU races
        // with a remote ACP agent modifying the file while chunks were in flight.
        if let Err(err) = verify_expected_sha256(&self.target_path, self.expected_sha256) {
            let _ = fs::remove_file(&self.temp_path);
            return Err(err);
        }

        // Preserve existing file permissions when overwriting.
        if let Ok(existing_meta) = fs::metadata(&self.target_path) {
            let _ = fs::set_permissions(&self.temp_path, existing_meta.permissions());
        }

        if let Err(err) = fs::rename(&self.temp_path, &self.target_path) {
            let _ = fs::remove_file(&self.temp_path);
            return Err(map_io_error("failed committing uploaded file", &err));
        }

        let actual_sha: [u8; 32] = self.hasher.finalize().into();
        Ok(actual_sha)
    }
}

impl RemoteFsService {
    #[must_use]
    pub fn new(remote_home: String) -> Self {
        Self { remote_home }
    }

    pub fn resolve_path(&self, raw: &str) -> Result<PathBuf, RemoteError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(RemoteError::new(
                RemoteErrorCode::PermissionDenied,
                format!("invalid remote path: {raw:?}"),
            ));
        }
        if trimmed == "~" {
            return Ok(PathBuf::from(&self.remote_home));
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return Ok(PathBuf::from(&self.remote_home).join(rest));
        }
        Ok(PathBuf::from(trimmed))
    }

    pub fn stat(
        &self,
        raw_path: &str,
        include_sha256: bool,
    ) -> Result<(bool, bool, u64, Option<[u8; 32]>), RemoteError> {
        let resolved = self.resolve_path(raw_path)?;
        let meta = match fs::metadata(&resolved) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok((false, false, 0, None));
            }
            Err(err) => return Err(map_io_error("failed statting remote path", &err)),
        };

        if meta.is_dir() {
            return Ok((true, true, 0, None));
        }
        if !meta.is_file() {
            return Ok((true, false, meta.len(), None));
        }

        let size = meta.len();
        let sha256 = if include_sha256 && size <= MAX_FS_TRANSFER_BYTES {
            let mut scratch = vec![0u8; FILE_CHUNK_SIZE];
            sha256_file_with_buf(&resolved, &mut scratch).ok()
        } else {
            None
        };
        Ok((true, false, size, sha256))
    }

    #[must_use]
    pub fn read_dirs_batch(&self, paths: &[String]) -> Vec<RemoteDirListing> {
        let mut matchers: HashMap<PathBuf, IgnoreMatcher> = HashMap::new();
        paths
            .iter()
            .map(|raw_dir| {
                let Ok(resolved) = self.resolve_path(raw_dir) else {
                    return RemoteDirListing {
                        dir: raw_dir.clone(),
                        entries: Vec::new(),
                    };
                };
                let dir_key = resolved.to_string_lossy().to_string();
                let ignore_root = find_ignore_root(&resolved);
                let ignore = matchers
                    .entry(ignore_root.clone())
                    .or_insert_with(|| IgnoreMatcher::for_root(&ignore_root));
                let entries = read_filtered_sorted_dir(&resolved, ignore);
                RemoteDirListing {
                    dir: dir_key,
                    entries,
                }
            })
            .collect()
    }

    pub fn read_file(
        &self,
        raw_path: &str,
        max_bytes: u64,
    ) -> Result<(Vec<u8>, [u8; 32], bool), RemoteError> {
        let resolved = self.resolve_path(raw_path)?;
        let cap = if max_bytes == 0 {
            MAX_FS_TRANSFER_BYTES
        } else {
            max_bytes.min(MAX_FS_TRANSFER_BYTES)
        };
        let meta = fs::metadata(&resolved)
            .map_err(|err| map_io_error("failed reading remote file metadata", &err))?;
        if meta.is_dir() {
            return Err(RemoteError::new(
                RemoteErrorCode::PermissionDenied,
                format!("{} is a directory", resolved.display()),
            ));
        }
        if !meta.is_file() {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                format!("{} is not a regular file", resolved.display()),
            ));
        }
        if meta.len() > cap {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!(
                    "remote file {} exceeds max_bytes limit ({} > {cap})",
                    resolved.display(),
                    meta.len()
                ),
            ));
        }

        let bytes =
            fs::read(&resolved).map_err(|err| map_io_error("failed reading remote file", &err))?;
        let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
        let is_binary = bytes[..probe_len].contains(&0);
        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
        Ok((bytes, sha256, is_binary))
    }

    pub fn begin_write(
        &self,
        stream_id: u64,
        raw_path: &str,
        expected_sha256: Option<[u8; 32]>,
        total_bytes: u64,
    ) -> Result<ActiveFsUpload, RemoteError> {
        if total_bytes > MAX_FS_TRANSFER_BYTES {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("remote write exceeds max size ({total_bytes} > {MAX_FS_TRANSFER_BYTES})"),
            ));
        }

        let target_path = self.resolve_path(raw_path)?;
        verify_expected_sha256(&target_path, expected_sha256)?;

        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| map_io_error("failed creating parent directory", &err))?;
        }

        let file_name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let temp_path = target_path.with_file_name(format!(".{file_name}.aera-tmp.{stream_id}"));

        let temp_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&temp_path)
            .map_err(|err| map_io_error("failed creating remote temp file", &err))?;

        Ok(ActiveFsUpload {
            target_path,
            temp_path,
            expected_sha256,
            expected_bytes: total_bytes,
            written_bytes: 0,
            hasher: Sha256::new(),
            temp_file,
        })
    }

    pub fn create_file(&self, raw_parent_dir: &str, raw_name: &str) -> Result<String, RemoteError> {
        let mut target = self.resolve_path(raw_parent_dir)?;
        let (display_rel, is_nested) = append_relative_subpath(&mut target, raw_name)?;
        if is_nested && let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| map_io_error("failed creating parent directory", &err))?;
        }
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::AlreadyExists {
                    RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("“{display_rel}” already exists"),
                    )
                } else {
                    map_io_error("failed creating remote file", &err)
                }
            })?;
        Ok(target.to_string_lossy().into_owned())
    }

    pub fn create_dir(&self, raw_parent_dir: &str, raw_name: &str) -> Result<String, RemoteError> {
        let mut target = self.resolve_path(raw_parent_dir)?;
        let (display_rel, _) = append_relative_subpath(&mut target, raw_name)?;
        if fs::symlink_metadata(&target).is_ok() {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("“{display_rel}” already exists"),
            ));
        }
        fs::create_dir_all(&target)
            .map_err(|err| map_io_error("failed creating remote folder", &err))?;
        Ok(target.to_string_lossy().into_owned())
    }

    pub fn rename_entry(&self, raw_path: &str, raw_new_name: &str) -> Result<String, RemoteError> {
        let path = self.resolve_path(raw_path)?;
        let new_name = validate_single_name(raw_new_name)?;
        let parent = path.parent().ok_or_else(|| {
            RemoteError::new(RemoteErrorCode::PermissionDenied, "cannot rename root path")
        })?;
        let old_name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
        if old_name == new_name {
            return Ok(path.to_string_lossy().into_owned());
        }
        let dest = parent.join(new_name);
        if fs::symlink_metadata(&dest).is_ok() {
            let is_case_only_same_entry =
                old_name.eq_ignore_ascii_case(new_name) && same_path_on_disk(&path, &dest);
            if !is_case_only_same_entry {
                return Err(RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("“{new_name}” already exists"),
                ));
            }
        }
        fs::rename(&path, &dest)
            .map_err(|err| map_io_error("failed renaming remote entry", &err))?;
        Ok(dest.to_string_lossy().into_owned())
    }

    pub fn move_entry(
        &self,
        raw_source: &str,
        raw_target_dir: &str,
    ) -> Result<String, RemoteError> {
        let source = self.resolve_path(raw_source)?;
        let target_dir = self.resolve_path(raw_target_dir)?;
        if !can_move_entry(&source, &target_dir) {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                "Cannot move an item into itself or the same folder",
            ));
        }
        if !target_dir.is_dir() {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                "Drop target is not a folder",
            ));
        }
        let file_name = source.file_name().ok_or_else(|| {
            RemoteError::new(RemoteErrorCode::PermissionDenied, "invalid source path")
        })?;
        let dest = target_dir.join(file_name);
        if fs::symlink_metadata(&dest).is_ok() {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("“{}” already exists", file_name.to_string_lossy()),
            ));
        }
        move_entry_to_exact_dest(&source, &dest)?;
        Ok(dest.to_string_lossy().into_owned())
    }

    pub fn trash_entry(&self, raw_path: &str) -> Result<(), RemoteError> {
        let path = self.resolve_path(raw_path)?;
        let meta = fs::symlink_metadata(&path).map_err(|_| {
            RemoteError::new(RemoteErrorCode::NotFound, "File or folder no longer exists")
        })?;
        self.move_to_trash_platform(&path, meta.is_dir())
    }

    #[cfg(target_os = "macos")]
    fn move_to_trash_platform(&self, path: &Path, is_dir: bool) -> Result<(), RemoteError> {
        use std::process::Command;

        match Command::new("/usr/bin/trash").arg(path).output() {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                if !stderr.is_empty() {
                    return Err(RemoteError::new(RemoteErrorCode::Internal, stderr));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(map_io_error("failed moving remote entry to Trash", &err)),
        }

        let trash_dir = PathBuf::from(&self.remote_home).join(".Trash");
        move_to_trash_directory(path, is_dir, &trash_dir).map(|_| ())
    }

    #[cfg(not(target_os = "macos"))]
    fn move_to_trash_platform(&self, path: &Path, is_dir: bool) -> Result<(), RemoteError> {
        use std::process::Command;

        static GIO_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

        if !GIO_UNAVAILABLE.load(AtomicOrdering::Relaxed) {
            match Command::new("gio")
                .arg("trash")
                .arg("--")
                .arg(path)
                .output()
            {
                Ok(out) if out.status.success() => return Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    GIO_UNAVAILABLE.store(true, AtomicOrdering::Relaxed);
                }
                Ok(_) | Err(_) => {}
            }
        }

        let trash_root = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(|v| PathBuf::from(v).join("Trash"))
            .unwrap_or_else(|| PathBuf::from(&self.remote_home).join(".local/share/Trash"));
        move_to_xdg_trash(path, is_dir, &trash_root).map(|_| ())
    }
}

fn validate_segment(segment: &str) -> Result<&str, RemoteError> {
    if segment.is_empty() {
        return Err(RemoteError::new(
            RemoteErrorCode::Internal,
            "Name cannot be empty",
        ));
    }
    if segment == "." || segment == ".." {
        return Err(RemoteError::new(
            RemoteErrorCode::PermissionDenied,
            "Name cannot be “.” or “..”",
        ));
    }
    if segment.contains('\0') {
        return Err(RemoteError::new(
            RemoteErrorCode::PermissionDenied,
            "Name contains an invalid character",
        ));
    }
    Ok(segment)
}

fn validate_single_name(raw: &str) -> Result<&str, RemoteError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RemoteError::new(
            RemoteErrorCode::Internal,
            "Name cannot be empty",
        ));
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(RemoteError::new(
            RemoteErrorCode::PermissionDenied,
            "Name cannot contain path separators",
        ));
    }
    validate_segment(trimmed)
}

fn append_relative_subpath<'a>(
    base: &mut PathBuf,
    raw: &'a str,
) -> Result<(&'a str, bool), RemoteError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RemoteError::new(
            RemoteErrorCode::Internal,
            "Name cannot be empty",
        ));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(RemoteError::new(
            RemoteErrorCode::PermissionDenied,
            "Path must be relative to the target folder",
        ));
    }
    if trimmed.len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return Err(RemoteError::new(
            RemoteErrorCode::PermissionDenied,
            "Path must be relative to the target folder",
        ));
    }

    let mut segment_count = 0usize;
    for segment in trimmed.split(['/', '\\']) {
        base.push(validate_segment(segment)?);
        segment_count += 1;
    }
    if segment_count == 0 {
        return Err(RemoteError::new(
            RemoteErrorCode::Internal,
            "Name cannot be empty",
        ));
    }
    Ok((trimmed, segment_count > 1))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn same_path_on_disk(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
            return ma.dev() == mb.dev() && ma.ino() == mb.ino();
        }
        false
    }
    #[cfg(not(unix))]
    {
        a.canonicalize()
            .ok()
            .zip(b.canonicalize().ok())
            .is_some_and(|(ca, cb)| ca == cb)
    }
}

#[inline]
fn can_move_entry_fast(source: &Path, target_dir: &Path) -> bool {
    source != target_dir && source.parent() != Some(target_dir) && !target_dir.starts_with(source)
}

fn can_move_entry(source: &Path, target_dir: &Path) -> bool {
    if !can_move_entry_fast(source, target_dir) {
        return false;
    }
    if let (Ok(c_src), Ok(c_dst)) = (fs::canonicalize(source), fs::canonicalize(target_dir)) {
        return can_move_entry_fast(&c_src, &c_dst);
    }
    let src = normalize_lexical(source);
    let dst = normalize_lexical(target_dir);
    can_move_entry_fast(&src, &dst)
}

fn split_copy_name(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(dot_idx) if dot_idx > 0 => (&name[..dot_idx], &name[dot_idx..]),
        _ => (name, ""),
    }
}

fn unique_destination(target_dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let mut candidate = target_dir.join(name);
    if fs::symlink_metadata(&candidate).is_err() {
        return candidate;
    }
    let (stem, ext) = split_copy_name(name, is_dir);
    let mut name_buf = String::with_capacity(stem.len() + ext.len() + 12);
    name_buf.push_str(stem);
    name_buf.push_str(" copy");
    let prefix_len = name_buf.len();
    name_buf.push_str(ext);
    candidate.set_file_name(&name_buf);
    if fs::symlink_metadata(&candidate).is_err() {
        return candidate;
    }
    for n in 2usize..10_000 {
        name_buf.truncate(prefix_len);
        let _ = write!(name_buf, " {n}{ext}");
        candidate.set_file_name(&name_buf);
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    name_buf.truncate(prefix_len);
    let _ = write!(name_buf, "-{}{ext}", std::process::id());
    candidate.set_file_name(&name_buf);
    candidate
}

fn copy_path_recursive(source: &Path, dest: &Path) -> Result<(), RemoteError> {
    let mut src_buf = source.to_path_buf();
    let mut dst_buf = dest.to_path_buf();
    let ft = fs::symlink_metadata(&src_buf)
        .map_err(|err| map_io_error("failed inspecting source path", &err))?
        .file_type();
    copy_path_recursive_buf(&mut src_buf, &mut dst_buf, ft)
}

fn copy_path_recursive_buf(
    source: &mut PathBuf,
    dest: &mut PathBuf,
    file_type: fs::FileType,
) -> Result<(), RemoteError> {
    if file_type.is_symlink() {
        let target = fs::read_link(&*source)
            .map_err(|err| map_io_error("failed reading symlink target", &err))?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &*dest)
                .map_err(|err| map_io_error("failed copying symlink", &err))?;
        }
        #[cfg(windows)]
        {
            if source.is_dir() {
                std::os::windows::fs::symlink_dir(&target, &*dest)
                    .map_err(|err| map_io_error("failed copying symlink", &err))?;
            } else {
                std::os::windows::fs::symlink_file(&target, &*dest)
                    .map_err(|err| map_io_error("failed copying symlink", &err))?;
            }
        }
        return Ok(());
    }
    if file_type.is_dir() {
        fs::create_dir_all(&*dest)
            .map_err(|err| map_io_error("failed creating destination directory", &err))?;
        for entry in fs::read_dir(&*source)
            .map_err(|err| map_io_error("failed listing source directory", &err))?
        {
            let entry = entry.map_err(|err| map_io_error("failed reading dir entry", &err))?;
            let child_name = entry.file_name();
            source.push(&child_name);
            dest.push(&child_name);
            let child_ft = entry
                .file_type()
                .or_else(|_| fs::symlink_metadata(&*source).map(|m| m.file_type()))
                .map_err(|err| map_io_error("failed inspecting source path", &err));
            let res = child_ft.and_then(|ft| copy_path_recursive_buf(source, dest, ft));
            source.pop();
            dest.pop();
            res?;
        }
        return Ok(());
    }
    fs::copy(&*source, &*dest).map_err(|err| map_io_error("failed copying file", &err))?;
    Ok(())
}

fn remove_entry_no_follow(path: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn move_entry_to_exact_dest(source: &Path, dest: &Path) -> Result<(), RemoteError> {
    match fs::rename(source, dest) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::CrossesDevices => {
            if let Err(copy_err) = copy_path_recursive(source, dest) {
                let _ = remove_entry_no_follow(dest);
                return Err(copy_err);
            }
            remove_entry_no_follow(source)
                .map_err(|rem_err| map_io_error("failed removing moved source", &rem_err))
        }
        Err(err) => Err(map_io_error("failed moving remote entry", &err)),
    }
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn move_to_trash_directory(
    path: &Path,
    is_dir: bool,
    trash_dir: &Path,
) -> Result<PathBuf, RemoteError> {
    fs::create_dir_all(trash_dir)
        .map_err(|err| map_io_error("failed creating Trash directory", &err))?;
    let name = path
        .file_name()
        .map(OsStr::to_string_lossy)
        .ok_or_else(|| RemoteError::new(RemoteErrorCode::PermissionDenied, "invalid path"))?;
    let dest = unique_destination(trash_dir, &name, is_dir);
    move_entry_to_exact_dest(path, &dest)?;
    Ok(dest)
}

#[cfg_attr(all(target_os = "macos", not(test)), allow(dead_code))]
fn move_to_xdg_trash(path: &Path, is_dir: bool, trash_root: &Path) -> Result<PathBuf, RemoteError> {
    let files_dir = trash_root.join("files");
    let info_dir = trash_root.join("info");
    fs::create_dir_all(&files_dir)
        .map_err(|err| map_io_error("failed creating XDG Trash files dir", &err))?;
    fs::create_dir_all(&info_dir)
        .map_err(|err| map_io_error("failed creating XDG Trash info dir", &err))?;

    let name = path
        .file_name()
        .map(OsStr::to_string_lossy)
        .ok_or_else(|| RemoteError::new(RemoteErrorCode::PermissionDenied, "invalid path"))?;
    let dest = unique_destination(&files_dir, &name, is_dir);
    let dest_name_cow = dest.file_name().map(OsStr::to_string_lossy);
    let dest_name = dest_name_cow.as_deref().unwrap_or(name.as_ref());

    let abs_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let abs_lossy = abs_path.to_string_lossy();
    let mut info_body = String::with_capacity(abs_lossy.len() + 64);
    info_body.push_str("[Trash Info]\nPath=");
    write_percent_encoded_trash_path(&mut info_body, &abs_lossy);
    info_body.push_str("\nDeletionDate=");
    write_xdg_deletion_date(&mut info_body, std::time::SystemTime::now());
    info_body.push('\n');

    let mut info_file_name = String::with_capacity(dest_name.len() + ".trashinfo".len());
    info_file_name.push_str(dest_name);
    info_file_name.push_str(".trashinfo");
    let info_path = info_dir.join(&info_file_name);
    fs::write(&info_path, info_body)
        .map_err(|err| map_io_error("failed writing XDG trashinfo", &err))?;

    if let Err(err) = move_entry_to_exact_dest(path, &dest) {
        let _ = fs::remove_file(&info_path);
        return Err(err);
    }
    Ok(dest)
}

#[cfg_attr(all(target_os = "macos", not(test)), allow(dead_code))]
fn write_xdg_deletion_date(out: &mut String, now: std::time::SystemTime) {
    let secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400).cast_signed();
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097).cast_unsigned();
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe.cast_signed() + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    let _ = write!(
        out,
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"
    );
}

#[cfg_attr(all(target_os = "macos", not(test)), allow(dead_code))]
fn write_percent_encoded_trash_path(out: &mut String, raw: &str) {
    for &byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            other => {
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
}

fn verify_expected_sha256(
    target_path: &Path,
    expected_sha256: Option<[u8; 32]>,
) -> Result<(), RemoteError> {
    let Some(expected) = expected_sha256 else {
        if let Ok(meta) = fs::metadata(target_path)
            && meta.is_dir()
        {
            return Err(RemoteError::new(
                RemoteErrorCode::PermissionDenied,
                format!("{} is a directory", target_path.display()),
            ));
        }
        return Ok(());
    };

    match fs::metadata(target_path) {
        Ok(meta) => {
            if meta.is_dir() {
                return Err(RemoteError::new(
                    RemoteErrorCode::PermissionDenied,
                    format!("{} is a directory", target_path.display()),
                ));
            }
            let mut scratch = vec![0u8; FILE_CHUNK_SIZE];
            let current = sha256_file_with_buf(target_path, &mut scratch)
                .map_err(|err| RemoteError::new(RemoteErrorCode::Internal, err.to_string()))?;
            if current != expected {
                return Err(RemoteError::new(
                    RemoteErrorCode::HashConflict,
                    format!(
                        "file changed externally on remote host: {}",
                        target_path.display()
                    ),
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(RemoteError::new(
            RemoteErrorCode::HashConflict,
            format!(
                "file no longer exists on remote host: {}",
                target_path.display()
            ),
        )),
        Err(err) => Err(map_io_error("failed checking remote file hash", &err)),
    }
}

fn read_filtered_sorted_dir(dir: &Path, ignore: &mut IgnoreMatcher) -> Vec<RemoteDirEntry> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    for entry in read_dir.flatten() {
        let name_os = entry.file_name();
        let name_cow = name_os.to_string_lossy();
        if is_hidden_dotfile(&name_cow) {
            continue;
        }
        let full_path = entry.path();
        let meta = match entry.file_type() {
            Ok(ft) if ft.is_symlink() => fs::metadata(&full_path).ok(),
            Ok(ft) if ft.is_dir() => {
                if ignore.is_entry_ignored(dir, &name_cow, true) {
                    continue;
                }
                entries.push(RemoteDirEntry {
                    name: name_cow.into_owned(),
                    path: normalize_rel_path(&full_path),
                    is_dir: true,
                    size: 0,
                });
                continue;
            }
            Ok(_) | Err(_) => fs::metadata(&full_path).ok(),
        };

        let is_dir = meta.as_ref().is_some_and(fs::Metadata::is_dir);
        if is_dir && ignore.is_entry_ignored(dir, &name_cow, true) {
            continue;
        }
        let size = if is_dir {
            0
        } else {
            meta.as_ref().map_or(0, fs::Metadata::len)
        };
        entries.push(RemoteDirEntry {
            name: name_cow.into_owned(),
            path: normalize_rel_path(&full_path),
            is_dir,
            size,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| cmp_ignore_case(&a.name, &b.name))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries
}

#[inline]
fn cmp_ignore_case(a: &str, b: &str) -> Ordering {
    let mut a_bytes = a.bytes();
    let mut b_bytes = b.bytes();
    loop {
        match (a_bytes.next(), b_bytes.next()) {
            (Some(ab), Some(bb)) if ab.is_ascii() && bb.is_ascii() => {
                let ord = ab.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(_), Some(_)) => {
                return a
                    .chars()
                    .flat_map(char::to_lowercase)
                    .cmp(b.chars().flat_map(char::to_lowercase));
            }
        }
    }
}

fn map_io_error(context: &str, err: &std::io::Error) -> RemoteError {
    let code = match err.kind() {
        std::io::ErrorKind::NotFound => RemoteErrorCode::NotFound,
        std::io::ErrorKind::PermissionDenied => RemoteErrorCode::PermissionDenied,
        _ => RemoteErrorCode::Internal,
    };
    RemoteError::new(code, format!("{context}: {err}"))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn resolve_path_expands_tilde_and_rejects_null_bytes() {
        let svc = RemoteFsService::new("/home/max".to_string());
        assert_eq!(
            svc.resolve_path("~").expect("~"),
            PathBuf::from("/home/max")
        );
        assert_eq!(
            svc.resolve_path("~/dev/app").expect("~/dev/app"),
            PathBuf::from("/home/max/dev/app")
        );
        assert_eq!(
            svc.resolve_path("/srv/app").expect("/srv/app"),
            PathBuf::from("/srv/app")
        );
        assert_eq!(
            svc.resolve_path("bad\0path").expect_err("null").code,
            RemoteErrorCode::PermissionDenied
        );
    }

    #[test]
    fn read_dirs_batch_filters_ignored_and_sorts_dirs_first() {
        let dir = TempDir::new().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("src")).expect("src");
        fs::create_dir_all(root.join("assets")).expect("assets");
        fs::create_dir_all(root.join("target/debug")).expect("target");
        fs::create_dir_all(root.join(".git/objects")).expect(".git");
        fs::write(root.join("Cargo.toml"), "pkg\n").expect("cargo");
        fs::write(root.join(".gitignore"), "target/\n").expect("gitignore");
        fs::write(root.join(".env"), "A=1\n").expect("env");
        fs::write(root.join(".hidden"), "x\n").expect("hidden");

        let svc = RemoteFsService::new(root.to_string_lossy().to_string());
        let batch = svc.read_dirs_batch(&["~".to_string()]);
        assert_eq!(batch.len(), 1);
        let names: Vec<&str> = batch[0].entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["assets", "src", ".env", ".gitignore", "Cargo.toml"]
        );
    }

    #[test]
    fn write_detects_hash_conflict_and_preserves_existing_file() {
        let dir = TempDir::new().expect("tempdir");
        let file = dir.path().join("demo.rs");
        fs::write(&file, b"initial\n").expect("write initial");

        let svc = RemoteFsService::new(dir.path().to_string_lossy().to_string());
        let (bytes, sha, is_bin) = svc
            .read_file(&file.to_string_lossy(), 1024)
            .expect("read file");
        assert!(!is_bin);
        assert_eq!(bytes, b"initial\n");

        // Concurrent external edit while user is editing in UI.
        fs::write(&file, b"agent edited\n").expect("agent edit");

        let err = svc
            .begin_write(1, &file.to_string_lossy(), Some(sha), 10)
            .expect_err("must reject stale expected_sha256");
        assert_eq!(err.code, RemoteErrorCode::HashConflict);
        assert_eq!(fs::read(&file).expect("read"), b"agent edited\n");

        // Force overwrite (`expected_sha256: None`) succeeds atomically.
        let mut up = svc
            .begin_write(2, &file.to_string_lossy(), None, 9)
            .expect("begin force");
        up.write_chunk(b"override\n").expect("chunk");
        let new_sha = up.finish().expect("finish");
        assert_eq!(fs::read(&file).expect("read"), b"override\n");
        let expected_sha: [u8; 32] = Sha256::digest(b"override\n").into();
        assert_eq!(new_sha, expected_sha);
    }

    #[test]
    fn create_rename_move_and_trash_manage_remote_files_safely() {
        let dir = TempDir::new().expect("tempdir");
        let root = dir.path();
        let svc = RemoteFsService::new(root.to_string_lossy().to_string());

        // Create nested file and folder.
        let created_file = svc
            .create_file("~", "docs/notes.md")
            .expect("create nested file");
        assert!(Path::new(&created_file).is_file());
        assert!(svc.create_file("~", "docs/notes.md").is_err());
        assert!(svc.create_file("~", "../escape.txt").is_err());

        let inbox = svc.create_dir("~", "inbox").expect("create dir");
        assert!(Path::new(&inbox).is_dir());
        assert!(svc.create_dir("~", "inbox").is_err());

        // Rename file in-place (including case-only).
        let renamed_case = svc
            .rename_entry(&created_file, "Notes.md")
            .expect("case rename");
        assert!(Path::new(&renamed_case).is_file());
        let renamed = svc
            .rename_entry(&renamed_case, "summary.md")
            .expect("rename");
        assert_eq!(
            Path::new(&renamed).file_name(),
            Some(OsStr::new("summary.md"))
        );

        // Move file into inbox; moving folder into itself fails.
        assert!(svc.move_entry(&inbox, &inbox).is_err());
        let moved = svc.move_entry(&renamed, &inbox).expect("move file");
        assert!(!Path::new(&renamed).exists());
        assert!(Path::new(&moved).is_file());

        // XDG trash preserves file and writes spec-compliant .trashinfo.
        let xdg_root = root.join("xdg-trash");
        let trashed = move_to_xdg_trash(Path::new(&moved), false, &xdg_root).expect("xdg trash");
        assert!(!Path::new(&moved).exists());
        assert!(trashed.is_file());
        let info =
            fs::read_to_string(xdg_root.join("info/summary.md.trashinfo")).expect("read trashinfo");
        assert!(info.contains("[Trash Info]"));
        assert!(info.contains("DeletionDate="));

        // Lightweight stat skips SHA-256 hashing while full stat returns it.
        let (exists, is_dir, size, hash_skipped) = svc
            .stat(&trashed.to_string_lossy(), false)
            .expect("lightweight stat");
        assert!(exists && !is_dir && size == 0 && hash_skipped.is_none());
        let (_, _, _, hash_full) = svc
            .stat(&trashed.to_string_lossy(), true)
            .expect("full stat");
        assert!(hash_full.is_some());
    }
}
