//! Client-side ACP profile delta-sync over `RemoteHostClient`.

use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::Context as _;
use sha2::{Digest as _, Sha256};

use crate::client::RemoteHostClient;
use crate::protocol::FILE_CHUNK_SIZE;
use crate::protocol::profile::{
    ProfileFileDigest, ProfileSyncMode, matches_sync_rule, sync_rule_for_agent,
};
use crate::protocol::rpc::{RemoteError, RemoteErrorCode, RpcRequest, RpcResponse};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileSyncReport {
    pub uploaded: Vec<String>,
    pub downloaded: Vec<String>,
}

#[derive(Debug, Default)]
pub struct ProfileSyncClient;

impl ProfileSyncClient {
    /// Collects local profile files matching the allowlist/exclude rules for `root_agent_id`.
    pub fn collect_local_manifest(
        local_profile_dir: &Path,
        root_agent_id: &str,
    ) -> anyhow::Result<Vec<ProfileFileDigest>> {
        if !local_profile_dir.is_dir() {
            return Ok(Vec::new());
        }
        let rule = sync_rule_for_agent(root_agent_id);
        let mut out = Vec::new();
        let mut stack = vec![local_profile_dir.to_path_buf()];
        let mut scratch = vec![0u8; FILE_CHUNK_SIZE];

        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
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
                let Ok(rel) = path.strip_prefix(local_profile_dir) else {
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
                if !matches_sync_rule(&rule, &rel_posix, size) {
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

    /// Synchronizes `local_profile_dir` against the remote daemon's profile store.
    pub async fn sync_profile(
        client: &RemoteHostClient,
        local_profile_dir: &Path,
        profile_id: &str,
        root_agent_id: &str,
        mode: ProfileSyncMode,
    ) -> Result<ProfileSyncReport, RemoteError> {
        if mode == ProfileSyncMode::RemoteOnly {
            return Ok(ProfileSyncReport::default());
        }

        let local_files =
            Self::collect_local_manifest(local_profile_dir, root_agent_id).map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed scanning local profile {profile_id}: {err}"),
                )
            })?;

        let resp = client
            .call(RpcRequest::ProfileDiffManifest {
                profile_id: profile_id.to_string(),
                root_agent_id: Some(root_agent_id.to_string()),
                files: local_files.clone(),
            })
            .await?;

        let RpcResponse::ProfileMissingFiles {
            missing_paths,
            newer_on_remote,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to ProfileDiffManifest: {resp:?}"),
            ));
        };

        let mut report = ProfileSyncReport::default();

        for rel_path in missing_paths {
            let local_digest = local_files.iter().find(|f| f.rel_path == rel_path);
            let Some(digest) = local_digest else {
                continue;
            };
            let full_path = resolve_safe_local_rel(local_profile_dir, &rel_path)?;
            let bytes = fs::read(&full_path).map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed reading local profile file {rel_path}: {err}"),
                )
            })?;

            let resp = client
                .call(RpcRequest::ProfileUploadBegin {
                    profile_id: profile_id.to_string(),
                    rel_path: rel_path.clone(),
                    unix_mode: digest.unix_mode,
                    total_bytes: bytes.len() as u64,
                    sha256: digest.sha256,
                })
                .await?;

            let RpcResponse::UploadReady { upload_stream_id } = resp else {
                return Err(RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("unexpected response to ProfileUploadBegin: {resp:?}"),
                ));
            };

            client.write_binary_stream(upload_stream_id, &bytes).await?;
            report.uploaded.push(rel_path);
        }

        for remote_digest in newer_on_remote {
            Self::pull_remote_file(
                client,
                local_profile_dir,
                profile_id,
                &remote_digest.rel_path,
                Some(remote_digest.unix_mode),
            )
            .await?;
            report.downloaded.push(remote_digest.rel_path);
        }

        Ok(report)
    }

    /// Downloads a single file from the remote profile store and writes it atomically (`0600`).
    pub async fn pull_remote_file(
        client: &RemoteHostClient,
        local_profile_dir: &Path,
        profile_id: &str,
        rel_path: &str,
        #[cfg_attr(not(unix), allow(unused_variables))] unix_mode: Option<u32>,
    ) -> Result<(), RemoteError> {
        let target = resolve_safe_local_rel(local_profile_dir, rel_path)?;
        let resp = client
            .call(RpcRequest::ProfileDownloadFile {
                profile_id: profile_id.to_string(),
                rel_path: rel_path.to_string(),
            })
            .await?;

        let RpcResponse::FsFileReady {
            download_stream_id,
            total_bytes,
            sha256,
            ..
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to ProfileDownloadFile: {resp:?}"),
            ));
        };

        let bytes = client
            .read_binary_stream(download_stream_id, total_bytes)
            .await?;
        let actual_sha: [u8; 32] = Sha256::digest(&bytes).into();
        if actual_sha != sha256 {
            return Err(RemoteError::new(
                RemoteErrorCode::HashConflict,
                format!("downloaded profile file {rel_path} failed SHA-256 verification"),
            ));
        }

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed creating local profile dir: {err}"),
                )
            })?;
        }

        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let tmp = target.with_file_name(format!(".{name}.tmp.{}", std::process::id()));
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed creating local temp profile file: {err}"),
            )
        })?;
        file.write_all(&bytes)
            .and_then(|()| file.flush())
            .map_err(|err| {
                let _ = fs::remove_file(&tmp);
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed writing local temp profile file: {err}"),
                )
            })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = 0o600 | (unix_mode.unwrap_or(0o600) & 0o100);
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode));
        }

        fs::rename(&tmp, &target).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed committing local profile file: {err}"),
            )
        })?;

        Ok(())
    }
}

fn resolve_safe_local_rel(root: &Path, rel_path: &str) -> Result<PathBuf, RemoteError> {
    if rel_path.is_empty() || rel_path.contains('\0') || rel_path.contains('\\') {
        return Err(RemoteError::new(
            RemoteErrorCode::PermissionDenied,
            format!("invalid relative profile path: {rel_path}"),
        ));
    }
    let mut cleaned = PathBuf::new();
    for comp in Path::new(rel_path).components() {
        match comp {
            Component::Normal(part) => cleaned.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(RemoteError::new(
                    RemoteErrorCode::PermissionDenied,
                    format!("unsafe profile path traversal: {rel_path}"),
                ));
            }
        }
    }
    Ok(root.join(cleaned))
}

fn sha256_file_with_buf(path: &Path, buf: &mut [u8]) -> anyhow::Result<[u8; 32]> {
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

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn collect_local_manifest_filters_and_hashes_deterministically() {
        let tmp = TempDir::new().expect("tempdir");
        let prof = tmp.path();
        fs::write(prof.join(".credentials.json"), br#"{"token":"abc"}"#).expect("creds");
        fs::write(prof.join("settings.json"), br#"{"theme":"dark"}"#).expect("settings");
        fs::create_dir_all(prof.join("projects/p1")).expect("mkdir projects");
        fs::write(prof.join("projects/p1/chat.jsonl"), b"ignored").expect("jsonl");
        fs::write(prof.join("state.db-wal"), b"ignored").expect("db");

        let manifest = ProfileSyncClient::collect_local_manifest(prof, "claude-code-acp")
            .expect("collect manifest");
        let paths: Vec<_> = manifest.iter().map(|d| d.rel_path.as_str()).collect();
        assert_eq!(paths, vec![".credentials.json", "settings.json"]);
        assert_eq!(manifest[0].size, 15);
        assert_ne!(manifest[0].sha256, [0u8; 32]);
    }
}
