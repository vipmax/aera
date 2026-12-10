//! Server-side remote project filesystem operations (`FsStat`, `FsReadDirsBatch`, `FsReadFile`, `FsWriteFile`).

use std::cmp::Ordering;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::protocol::FILE_CHUNK_SIZE;
use crate::protocol::rpc::{RemoteDirEntry, RemoteDirListing, RemoteError, RemoteErrorCode};
use crate::server::profile_store::sha256_file_with_buf;

/// Default hard cap for single file reads/writes over RPC (32 MiB).
pub const MAX_FS_TRANSFER_BYTES: u64 = 32 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 4096;

const IGNORED_DIRECTORIES: &[&str] = &[
    ".git",
    ".build",
    ".swiftpm",
    "node_modules",
    "dist",
    "build",
    "target",
    "Pods",
    "Carthage",
    "DerivedData",
    ".svn",
    ".hg",
    ".bzr",
    ".cache",
    ".idea",
    ".vscode",
    ".gemini",
    ".zig-cache",
    "zig-out",
    "zig-cache",
    ".turbo",
    ".next",
    ".nuxt",
    "venv",
    ".venv",
    "env",
    ".env",
    "coverage",
    ".nyc_output",
    "vendor",
];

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

    pub fn stat(&self, raw_path: &str) -> Result<(bool, bool, u64, Option<[u8; 32]>), RemoteError> {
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
        let sha256 = if size <= MAX_FS_TRANSFER_BYTES {
            let mut scratch = vec![0u8; FILE_CHUNK_SIZE];
            sha256_file_with_buf(&resolved, &mut scratch).ok()
        } else {
            None
        };
        Ok((true, false, size, sha256))
    }

    #[must_use]
    pub fn read_dirs_batch(&self, paths: &[String]) -> Vec<RemoteDirListing> {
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
                let entries = read_filtered_sorted_dir(&resolved);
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

fn read_filtered_sorted_dir(dir: &Path) -> Vec<RemoteDirEntry> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    for entry in read_dir.flatten() {
        let name_os = entry.file_name();
        let name_cow = name_os.to_string_lossy();
        if name_cow.starts_with('.') && name_cow != ".gitignore" && name_cow != ".env" {
            continue;
        }
        let full_path = entry.path();
        let meta = match entry.file_type() {
            Ok(ft) if ft.is_symlink() => fs::metadata(&full_path).ok(),
            Ok(ft) if ft.is_dir() => {
                if IGNORED_DIRECTORIES.contains(&name_cow.as_ref()) {
                    continue;
                }
                entries.push(RemoteDirEntry {
                    name: name_cow.into_owned(),
                    path: normalize_slash_path(&full_path),
                    is_dir: true,
                    size: 0,
                });
                continue;
            }
            Ok(_) | Err(_) => fs::metadata(&full_path).ok(),
        };

        let is_dir = meta.as_ref().is_some_and(fs::Metadata::is_dir);
        if is_dir && IGNORED_DIRECTORIES.contains(&name_cow.as_ref()) {
            continue;
        }
        let size = if is_dir {
            0
        } else {
            meta.as_ref().map_or(0, fs::Metadata::len)
        };
        entries.push(RemoteDirEntry {
            name: name_cow.into_owned(),
            path: normalize_slash_path(&full_path),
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

fn normalize_slash_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw.contains('\\') {
        raw.replace('\\', "/")
    } else {
        raw.into_owned()
    }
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
}
