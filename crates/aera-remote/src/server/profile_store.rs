//! Server-side storage and delta-comparison for synchronized ACP agent profiles.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context as _, bail};
use sha2::{Digest as _, Sha256};

use crate::protocol::FILE_CHUNK_SIZE;
use crate::protocol::profile::{ProfileFileDigest, matches_sync_rule, sync_rule_for_agent};
use crate::protocol::rpc::{RemoteError, RemoteErrorCode};

/// Maximum single profile file size accepted by the daemon (4 MiB hard cap).
pub const MAX_PROFILE_UPLOAD_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ProfileStore {
    profiles_dir: PathBuf,
}

#[derive(Debug)]
pub struct ActiveProfileUpload {
    pub profile_id: String,
    pub rel_path: String,
    pub target_path: PathBuf,
    pub temp_path: PathBuf,
    pub unix_mode: u32,
    pub expected_bytes: u64,
    pub expected_sha256: [u8; 32],
    pub written_bytes: u64,
    pub hasher: Sha256,
    pub temp_file: std::fs::File,
}

impl ActiveProfileUpload {
    pub fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), RemoteError> {
        let next_total = self.written_bytes.saturating_add(chunk.len() as u64);
        if next_total > self.expected_bytes || next_total > MAX_PROFILE_UPLOAD_BYTES {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!(
                    "profile upload chunk overflow for {}/{}: {} > {}",
                    self.profile_id, self.rel_path, next_total, self.expected_bytes
                ),
            ));
        }
        self.temp_file.write_all(chunk).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed writing profile temp file: {err}"),
            )
        })?;
        self.hasher.update(chunk);
        self.written_bytes = next_total;
        Ok(())
    }

    pub fn finish(mut self) -> Result<(), RemoteError> {
        if self.written_bytes != self.expected_bytes {
            let _ = fs::remove_file(&self.temp_path);
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!(
                    "profile upload size mismatch for {}/{}: got {}, expected {}",
                    self.profile_id, self.rel_path, self.written_bytes, self.expected_bytes
                ),
            ));
        }
        self.temp_file.flush().map_err(|err| {
            let _ = fs::remove_file(&self.temp_path);
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed flushing profile upload: {err}"),
            )
        })?;

        let actual_sha: [u8; 32] = self.hasher.finalize().into();
        if actual_sha != self.expected_sha256 {
            let _ = fs::remove_file(&self.temp_path);
            return Err(RemoteError::new(
                RemoteErrorCode::HashConflict,
                format!(
                    "profile upload SHA-256 mismatch for {}/{}",
                    self.profile_id, self.rel_path
                ),
            ));
        }

        if let Some(parent) = self.target_path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                let _ = fs::remove_file(&self.temp_path);
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed creating profile subdir: {err}"),
                )
            })?;
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // Always restrict to owner read/write (0600), preserving optional owner exec bit.
            let sanitized_mode = 0o600 | (self.unix_mode & 0o100);
            let perms = fs::Permissions::from_mode(sanitized_mode);
            fs::set_permissions(&self.temp_path, perms).map_err(|err| {
                let _ = fs::remove_file(&self.temp_path);
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed setting 0600 permissions: {err}"),
                )
            })?;
        }

        fs::rename(&self.temp_path, &self.target_path).map_err(|err| {
            let _ = fs::remove_file(&self.temp_path);
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed committing profile file: {err}"),
            )
        })?;

        Ok(())
    }
}

impl ProfileStore {
    #[must_use]
    pub fn new(profiles_dir: PathBuf) -> Self {
        Self { profiles_dir }
    }

    #[must_use]
    pub fn profiles_dir(&self) -> &Path {
        &self.profiles_dir
    }

    pub fn diff_manifest(
        &self,
        profile_id: &str,
        root_agent_id: Option<&str>,
        client_files: &[ProfileFileDigest],
    ) -> Result<(Vec<String>, Vec<ProfileFileDigest>), RemoteError> {
        let profile_root = self.profile_dir(profile_id)?;
        let rule_id = root_agent_id.unwrap_or(profile_id);
        let rule = sync_rule_for_agent(rule_id);

        let remote_files = scan_profile_dir(&profile_root, &rule).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed scanning remote profile {profile_id}: {err}"),
            )
        })?;

        let remote_by_path: HashMap<&str, &ProfileFileDigest> = remote_files
            .iter()
            .map(|d| (d.rel_path.as_str(), d))
            .collect();
        let client_by_path: HashMap<&str, &ProfileFileDigest> = client_files
            .iter()
            .map(|d| (d.rel_path.as_str(), d))
            .collect();

        let mut missing_paths = Vec::new();
        let mut newer_on_remote = Vec::new();

        for client in client_files {
            if !matches_sync_rule(&rule, &client.rel_path, client.size) {
                continue;
            }
            match remote_by_path.get(client.rel_path.as_str()) {
                None => {
                    missing_paths.push(client.rel_path.clone());
                }
                Some(remote) if remote.sha256 != client.sha256 => {
                    if remote.mtime_unix_secs > client.mtime_unix_secs {
                        newer_on_remote.push((*remote).clone());
                    } else {
                        missing_paths.push(client.rel_path.clone());
                    }
                }
                Some(_) => {}
            }
        }

        for remote in &remote_files {
            if !client_by_path.contains_key(remote.rel_path.as_str()) {
                newer_on_remote.push(remote.clone());
            }
        }

        missing_paths.sort();
        newer_on_remote.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

        Ok((missing_paths, newer_on_remote))
    }

    pub fn begin_upload(
        &self,
        stream_id: u64,
        profile_id: &str,
        rel_path: &str,
        unix_mode: u32,
        total_bytes: u64,
        sha256: [u8; 32],
    ) -> Result<ActiveProfileUpload, RemoteError> {
        if total_bytes > MAX_PROFILE_UPLOAD_BYTES {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("profile file too large: {total_bytes} > {MAX_PROFILE_UPLOAD_BYTES}"),
            ));
        }

        let profile_root = self.profile_dir(profile_id)?;
        let target_path = resolve_safe_rel_path(&profile_root, rel_path)?;
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed creating profile directory: {err}"),
                )
            })?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(&profile_root, fs::Permissions::from_mode(0o700));
        }

        let file_name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let temp_path = target_path.with_file_name(format!(".{file_name}.tmp.{stream_id}"));

        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let temp_file = opts.open(&temp_path).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed creating temp profile file: {err}"),
            )
        })?;

        Ok(ActiveProfileUpload {
            profile_id: profile_id.to_string(),
            rel_path: rel_path.to_string(),
            target_path,
            temp_path,
            unix_mode,
            expected_bytes: total_bytes,
            expected_sha256: sha256,
            written_bytes: 0,
            hasher: Sha256::new(),
            temp_file,
        })
    }

    pub fn read_file(
        &self,
        profile_id: &str,
        rel_path: &str,
    ) -> Result<(Vec<u8>, [u8; 32]), RemoteError> {
        let profile_root = self.profile_dir(profile_id)?;
        let path = resolve_safe_rel_path(&profile_root, rel_path)?;
        let meta = fs::metadata(&path).map_err(|err| {
            let code = if err.kind() == std::io::ErrorKind::NotFound {
                RemoteErrorCode::NotFound
            } else {
                RemoteErrorCode::Internal
            };
            RemoteError::new(code, format!("failed reading profile file: {err}"))
        })?;
        if meta.len() > MAX_PROFILE_UPLOAD_BYTES {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("profile file exceeds download limit: {}", meta.len()),
            ));
        }
        let bytes = fs::read(&path).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed reading profile file bytes: {err}"),
            )
        })?;
        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
        Ok((bytes, sha256))
    }

    fn profile_dir(&self, profile_id: &str) -> Result<PathBuf, RemoteError> {
        if !is_safe_segment(profile_id) {
            return Err(RemoteError::new(
                RemoteErrorCode::PermissionDenied,
                format!("invalid profile_id: {profile_id}"),
            ));
        }
        Ok(self.profiles_dir.join(profile_id))
    }
}

fn is_safe_segment(raw: &str) -> bool {
    !raw.is_empty()
        && raw != "."
        && raw != ".."
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains('\0')
}

pub fn resolve_safe_rel_path(root: &Path, rel_path: &str) -> Result<PathBuf, RemoteError> {
    if rel_path.is_empty() || rel_path.contains('\0') || rel_path.contains('\\') {
        return Err(RemoteError::new(
            RemoteErrorCode::PermissionDenied,
            format!("invalid relative path: {rel_path}"),
        ));
    }
    let rel = Path::new(rel_path);
    let mut cleaned = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => cleaned.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(RemoteError::new(
                    RemoteErrorCode::PermissionDenied,
                    format!("unsafe relative path traversal: {rel_path}"),
                ));
            }
        }
    }
    if cleaned.as_os_str().is_empty() {
        return Err(RemoteError::new(
            RemoteErrorCode::PermissionDenied,
            "empty relative path",
        ));
    }
    Ok(root.join(cleaned))
}

pub fn scan_profile_dir(
    root: &Path,
    rule: &crate::protocol::profile::ProfileSyncRule,
) -> anyhow::Result<Vec<ProfileFileDigest>> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut scratch = vec![0u8; FILE_CHUNK_SIZE];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = entry.file_name();
            if file_name
                .to_str()
                .is_some_and(|n| n.starts_with('.') && n.contains(".tmp."))
            {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_posix = rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => s.to_str(),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            let size = meta.len();
            if !matches_sync_rule(rule, &rel_posix, size) {
                continue;
            }
            let sha256 = sha256_file_with_buf(&path, &mut scratch)
                .with_context(|| format!("hashing {}", path.display()))?;
            let mtime_unix_secs = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));

            #[cfg(unix)]
            let unix_mode = {
                use std::os::unix::fs::PermissionsExt as _;
                meta.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let unix_mode = 0o600;

            out.push(ProfileFileDigest {
                rel_path: rel_posix,
                sha256,
                size,
                mtime_unix_secs,
                unix_mode,
            });
        }
    }

    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

pub fn sha256_file_with_buf(path: &Path, buf: &mut [u8]) -> anyhow::Result<[u8; 32]> {
    if buf.is_empty() {
        bail!("sha256 scratch buffer must be non-empty");
    }
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    loop {
        let n = file.read(buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}
