//! Remote ACP agent binary probing and ACP Registry installation on the daemon host.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use flate2::read::GzDecoder;
use sha2::{Digest as _, Sha256};
use tar::Archive;
use tokio::io::AsyncWriteExt as _;
use zip::ZipArchive;

use crate::protocol::FILE_CHUNK_SIZE;
use crate::protocol::rpc::{RemoteError, RemoteErrorCode, RemoteInstalledAgentStatus};

const ENTRYPOINT_MARKER: &str = ".aera-entrypoint";

#[derive(Debug, Clone)]
pub struct RemoteAgentInstaller {
    agent_bins_dir: PathBuf,
}

impl RemoteAgentInstaller {
    #[must_use]
    pub fn new(agent_bins_dir: PathBuf) -> Self {
        Self { agent_bins_dir }
    }

    #[must_use]
    pub fn agent_bins_dir(&self) -> &Path {
        &self.agent_bins_dir
    }

    #[must_use]
    pub fn probe_installed(&self, agent_ids: &[String]) -> Vec<RemoteInstalledAgentStatus> {
        self.probe_installed_with_prefs(agent_ids, &BTreeMap::new())
    }

    #[must_use]
    pub fn probe_installed_with_prefs(
        &self,
        agent_ids: &[String],
        preferred_cmds: &BTreeMap<String, String>,
    ) -> Vec<RemoteInstalledAgentStatus> {
        let path_dirs: Vec<PathBuf> =
            std::env::var_os("PATH").map_or_default(|p| std::env::split_paths(&p).collect());

        agent_ids
            .iter()
            .map(|agent_id| {
                let preferred = preferred_cmds.get(agent_id).map(String::as_str);
                self.probe_single(agent_id, preferred, &path_dirs)
            })
            .collect()
    }

    fn probe_single(
        &self,
        agent_id: &str,
        preferred_cmd: Option<&str>,
        path_dirs: &[PathBuf],
    ) -> RemoteInstalledAgentStatus {
        let seg = sanitize_segment(agent_id);
        let agent_root = self.agent_bins_dir.join(&seg);
        if let Some((version, exe_path)) =
            find_latest_installed_binary(&agent_root, agent_id, preferred_cmd)
        {
            return RemoteInstalledAgentStatus {
                agent_id: agent_id.to_string(),
                installed: true,
                version: Some(version),
                command: Some(exe_path.to_string_lossy().into_owned()),
            };
        }

        // Fallback: check PATH for executable matching `agent_id`.
        if is_safe_segment(agent_id) {
            for dir in path_dirs {
                let candidate = dir.join(agent_id);
                if is_executable_file(&candidate) {
                    return RemoteInstalledAgentStatus {
                        agent_id: agent_id.to_string(),
                        installed: true,
                        version: None,
                        command: Some(candidate.to_string_lossy().into_owned()),
                    };
                }
            }
        }

        RemoteInstalledAgentStatus {
            agent_id: agent_id.to_string(),
            installed: false,
            version: None,
            command: None,
        }
    }

    pub async fn install_from_registry(
        &self,
        agent_id: &str,
        version: &str,
        archive_url: &str,
        cmd_rel_path: &str,
        expected_sha256: Option<&str>,
    ) -> Result<String, RemoteError> {
        let seg_agent = sanitize_segment(agent_id);
        let seg_version = sanitize_segment(version);
        if seg_agent.is_empty() || seg_version.is_empty() {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                "invalid agent_id or version",
            ));
        }

        let target_dir = self.agent_bins_dir.join(&seg_agent).join(&seg_version);
        tokio::fs::create_dir_all(&target_dir)
            .await
            .map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed creating agent bin directory: {err}"),
                )
            })?;

        let archive_name = archive_url.rsplit('/').next().unwrap_or("archive.bin");
        let temp_archive = self.agent_bins_dir.join(format!(
            ".download-{}-{}-{}-{}",
            std::process::id(),
            seg_agent,
            seg_version,
            sanitize_segment(archive_name)
        ));

        let download_res = fetch_archive_to_path(archive_url, &temp_archive).await;
        if let Err(err) = download_res {
            let _ = tokio::fs::remove_file(&temp_archive).await;
            return Err(err);
        }

        let temp_for_extract = temp_archive.clone();
        let target_dir_clone = target_dir.clone();
        let url_owned = archive_url.to_string();
        let cmd_owned = cmd_rel_path.to_string();
        let sha_owned = expected_sha256.map(ToOwned::to_owned);

        let extract_res = tokio::task::spawn_blocking(move || {
            extract_and_verify_archive(
                &temp_for_extract,
                &target_dir_clone,
                &url_owned,
                &cmd_owned,
                sha_owned.as_deref(),
            )
        })
        .await
        .map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("agent extract task panicked: {err}"),
            )
        })?;

        let _ = tokio::fs::remove_file(&temp_archive).await;
        extract_res.map(|p| p.to_string_lossy().into_owned())
    }
}

async fn fetch_archive_to_path(url: &str, dest: &Path) -> Result<(), RemoteError> {
    if let Some(file_path) = url.strip_prefix("file://") {
        let src = PathBuf::from(file_path);
        tokio::fs::copy(&src, dest).await.map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::NotFound,
                format!("failed reading local archive {}: {err}", src.display()),
            )
        })?;
        return Ok(());
    }

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .tcp_keepalive(Duration::from_secs(30))
        .user_agent("aera-remote/0.1")
        .build()
        .map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed creating HTTP client: {err}"),
            )
        })?;

    let mut resp = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed downloading {url}: {err}"),
            )
        })?;

    let mut out = tokio::fs::File::create(dest).await.map_err(|err| {
        RemoteError::new(
            RemoteErrorCode::Internal,
            format!("failed creating temp archive {}: {err}", dest.display()),
        )
    })?;

    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        RemoteError::new(
            RemoteErrorCode::Internal,
            format!("failed streaming download: {err}"),
        )
    })? {
        out.write_all(&chunk).await.map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed writing temp archive: {err}"),
            )
        })?;
    }
    out.flush().await.map_err(|err| {
        RemoteError::new(
            RemoteErrorCode::Internal,
            format!("failed flushing temp archive: {err}"),
        )
    })?;
    Ok(())
}

fn extract_and_verify_archive(
    temp_archive: &Path,
    target_dir: &Path,
    archive_url: &str,
    cmd_rel_path: &str,
    expected_sha256: Option<&str>,
) -> Result<PathBuf, RemoteError> {
    if let Some(expected) = expected_sha256 {
        let normalized = expected.trim().to_ascii_lowercase();
        if !normalized.is_empty() {
            let actual = sha256_file_hex(temp_archive)?;
            if actual != normalized {
                return Err(RemoteError::new(
                    RemoteErrorCode::HashConflict,
                    format!("checksum mismatch: expected {normalized}, got {actual}"),
                ));
            }
        }
    }

    let lower = archive_url.to_ascii_lowercase();
    #[allow(clippy::case_sensitive_file_extension_comparisons)]
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let file = fs::File::open(temp_archive).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed opening tar.gz: {err}"),
            )
        })?;
        let decoder = GzDecoder::new(file);
        let mut archive = Archive::new(decoder);
        for entry in archive.entries().map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed listing tar.gz: {err}"),
            )
        })? {
            let mut entry = entry.map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed reading tar entry: {err}"),
                )
            })?;
            let path = entry.path().map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed reading tar entry path: {err}"),
                )
            })?;
            if !is_safe_archive_path(&path) {
                return Err(RemoteError::new(
                    RemoteErrorCode::PermissionDenied,
                    format!("unsafe path in tar archive: {}", path.display()),
                ));
            }
            entry.unpack_in(target_dir).map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed unpacking tar entry: {err}"),
                )
            })?;
        }
    } else if Path::new(&lower)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        let file = fs::File::open(temp_archive).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed opening zip: {err}"),
            )
        })?;
        let mut archive = ZipArchive::new(file).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed parsing zip: {err}"),
            )
        })?;
        archive.extract(target_dir).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed extracting zip: {err}"),
            )
        })?;
    } else {
        let cleaned = sanitize_cmd(cmd_rel_path);
        let dest = target_dir.join(&cleaned);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed creating parent dir: {err}"),
                )
            })?;
        }
        fs::copy(temp_archive, &dest).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed copying binary: {err}"),
            )
        })?;
    }

    let exe_path = find_executable(target_dir, cmd_rel_path).ok_or_else(|| {
        RemoteError::new(
            RemoteErrorCode::NotFound,
            format!(
                "downloaded executable '{cmd_rel_path}' not found in {}",
                target_dir.display()
            ),
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = fs::metadata(&exe_path)
            .map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed stat {}: {err}", exe_path.display()),
                )
            })?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&exe_path, perms).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed chmod {}: {err}", exe_path.display()),
            )
        })?;
    }

    if let Ok(rel) = exe_path.strip_prefix(target_dir) {
        let _ = fs::write(
            target_dir.join(ENTRYPOINT_MARKER),
            format!("{}\n", rel.to_string_lossy()),
        );
    }

    Ok(exe_path)
}

fn sha256_file_hex(path: &Path) -> Result<String, RemoteError> {
    let mut file = fs::File::open(path).map_err(|err| {
        RemoteError::new(
            RemoteErrorCode::Internal,
            format!("failed opening {} for sha256: {err}", path.display()),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; FILE_CHUNK_SIZE];
    loop {
        let n = file.read(&mut buf).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed reading {} for sha256: {err}", path.display()),
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn is_safe_archive_path(path: &Path) -> bool {
    !path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn sanitize_segment(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn is_safe_segment(raw: &str) -> bool {
    !raw.is_empty() && !raw.contains('/') && !raw.contains('\\') && !raw.contains('\0')
}

fn sanitize_cmd(cmd: &str) -> String {
    let trimmed = cmd.trim();
    let stripped = trimmed.strip_prefix("./").unwrap_or(trimmed);
    let safe_parts: Vec<&str> = Path::new(stripped)
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if safe_parts.is_empty() {
        "agent".to_string()
    } else {
        safe_parts.join("/")
    }
}

fn find_executable(dir: &Path, cmd: &str) -> Option<PathBuf> {
    let cleaned = sanitize_cmd(cmd);
    let direct = dir.join(&cleaned);
    if direct.is_file() {
        return Some(direct);
    }
    let wanted_name = Path::new(&cleaned).file_name()?.to_str()?;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for path in children {
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n == wanted_name)
            {
                return Some(path);
            }
        }
    }
    None
}

fn read_entrypoint_marker(ver_dir: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(ver_dir.join(ENTRYPOINT_MARKER)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rel = Path::new(trimmed);
    if !is_safe_archive_path(rel) {
        return None;
    }
    let candidate = ver_dir.join(rel);
    is_executable_file(&candidate).then_some(candidate)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum VersionSegment {
    Num(u64),
    Text(String),
}

fn parse_version_key(raw: &str) -> Vec<VersionSegment> {
    raw.trim()
        .trim_start_matches('v')
        .split(['.', '-', '_', '+'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            if let Ok(num) = part.parse::<u64>() {
                VersionSegment::Num(num)
            } else {
                VersionSegment::Text(part.to_ascii_lowercase())
            }
        })
        .collect()
}

fn find_latest_installed_binary(
    agent_root: &Path,
    agent_id: &str,
    preferred_cmd: Option<&str>,
) -> Option<(String, PathBuf)> {
    let entries = fs::read_dir(agent_root).ok()?;
    let mut version_dirs: Vec<(Vec<VersionSegment>, std::time::SystemTime, String, PathBuf)> =
        Vec::new();
    for entry in entries.flatten() {
        let ver_dir = entry.path();
        if !ver_dir.is_dir() {
            continue;
        }
        let version = entry.file_name().to_string_lossy().into_owned();
        let Ok(ver_meta) = fs::metadata(&ver_dir) else {
            continue;
        };
        let modified = ver_meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        version_dirs.push((parse_version_key(&version), modified, version, ver_dir));
    }
    version_dirs
        .sort_by_key(|dir_entry| Reverse((dir_entry.0.clone(), dir_entry.1, dir_entry.2.clone())));

    if let Some(pref) = preferred_cmd.map(str::trim).filter(|s| !s.is_empty()) {
        for (_, _, version, ver_dir) in &version_dirs {
            if let Some(path) = find_executable(ver_dir, pref).filter(|p| is_executable_file(p)) {
                return Some((version.clone(), path));
            }
        }
    }

    for (_, _, version, ver_dir) in version_dirs {
        if let Some(exe) = resolve_installed_executable(&ver_dir, agent_id, preferred_cmd) {
            return Some((version, exe));
        }
    }
    None
}

fn resolve_installed_executable(
    ver_dir: &Path,
    agent_id: &str,
    preferred_cmd: Option<&str>,
) -> Option<PathBuf> {
    if let Some(pref) = preferred_cmd
        && !pref.trim().is_empty()
        && let Some(path) = find_executable(ver_dir, pref).filter(|p| is_executable_file(p))
    {
        return Some(path);
    }

    if let Some(marked) = read_entrypoint_marker(ver_dir) {
        return Some(marked);
    }

    find_best_executable_in(ver_dir, agent_id)
}

fn executable_candidate_rank(path: &Path, agent_id: &str) -> u8 {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let norm_agent = agent_id.trim().to_ascii_lowercase();
    let short_agent = norm_agent
        .strip_suffix("-acp")
        .or_else(|| norm_agent.strip_suffix("_acp"))
        .unwrap_or(&norm_agent);

    if !norm_agent.is_empty()
        && (name == norm_agent
            || name.strip_suffix(".par").is_some_and(|s| s == norm_agent)
            || name.strip_suffix(".exe").is_some_and(|s| s == norm_agent)
            || (!short_agent.is_empty() && name == short_agent))
    {
        return 0;
    }
    if name.contains("acp") {
        return 1;
    }
    if !short_agent.is_empty() && name.contains(short_agent) {
        return 2;
    }
    3
}

fn find_best_executable_in(dir: &Path, agent_id: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    let mut best: Option<((u8, usize, String), PathBuf)> = None;
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'))
            {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if is_executable_file(&path) {
                let rel_path = path.strip_prefix(dir).unwrap_or(&path);
                let depth = rel_path.components().count();
                let rel_str = rel_path.to_string_lossy().into_owned();
                let key = (executable_candidate_rank(&path, agent_id), depth, rel_str);
                if best.as_ref().is_none_or(|(best_key, _)| key < *best_key) {
                    best = Some((key, path));
                }
            }
        }
    }
    best.map(|(_, path)| path)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_exec(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, b"#!/bin/sh\necho ok\n").expect("write exec");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut perms = fs::metadata(path).expect("stat").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).expect("chmod");
        }
    }

    #[test]
    fn probe_deterministically_avoids_aux_helper_binaries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ver_dir = tmp.path().join("antigravity-acp").join("1.5.2");
        let aux = ver_dir.join("localharness_external");
        let server = ver_dir.join("agy_acp_server.par");
        make_exec(&aux);
        make_exec(&server);

        let installer = RemoteAgentInstaller::new(tmp.path().to_path_buf());
        let without_prefs = installer.probe_installed(&["antigravity-acp".to_string()]);
        assert_eq!(without_prefs.len(), 1);
        assert!(without_prefs[0].installed);
        assert_eq!(
            without_prefs[0].command.as_deref(),
            Some(server.to_string_lossy().as_ref())
        );

        let mut prefs = BTreeMap::new();
        prefs.insert(
            "antigravity-acp".to_string(),
            "localharness_external".to_string(),
        );
        let with_prefs =
            installer.probe_installed_with_prefs(&["antigravity-acp".to_string()], &prefs);
        assert_eq!(
            with_prefs[0].command.as_deref(),
            Some(aux.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn extract_records_entrypoint_marker_for_future_probes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let archive_path = tmp.path().join("multi.tar.gz");
        {
            let gz_file = fs::File::create(&archive_path).expect("create archive");
            let enc = flate2::write::GzEncoder::new(gz_file, flate2::Compression::default());
            let mut tar = tar::Builder::new(enc);
            for (rel, body) in [
                ("aa_helper", b"#!/bin/sh\nexit 1\n".as_slice()),
                ("bin/my_runner", b"#!/bin/sh\necho runner\n".as_slice()),
            ] {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(body.len() as u64);
                hdr.set_mode(0o755);
                hdr.set_cksum();
                tar.append_data(&mut hdr, rel, body).expect("append entry");
            }
            let enc = tar.into_inner().expect("finish tar");
            enc.finish().expect("finish gz");
        }

        let target_dir = tmp.path().join("bins").join("custom-agent").join("1.0.0");
        fs::create_dir_all(&target_dir).expect("mkdir target");
        let exe = extract_and_verify_archive(
            &archive_path,
            &target_dir,
            "https://example.invalid/multi.tar.gz",
            "./bin/my_runner",
            None,
        )
        .expect("extract");
        assert_eq!(exe, target_dir.join("bin").join("my_runner"));
        assert!(target_dir.join(ENTRYPOINT_MARKER).is_file());

        let installer = RemoteAgentInstaller::new(tmp.path().join("bins"));
        let res = installer.probe_installed(&["custom-agent".to_string()]);
        assert!(res[0].installed);
        assert_eq!(
            res[0].command.as_deref(),
            Some(exe.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn probe_prefers_numeric_latest_version_and_matching_preferred_cmd() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let old_dir = tmp.path().join("antigravity-acp").join("1.5.2");
        let new_dir = tmp.path().join("antigravity-acp").join("1.5.29");
        let newest_dir = tmp.path().join("antigravity-acp").join("1.10.0");

        let old_bin = old_dir.join("agy_acp_server.par");
        let new_bin = new_dir.join("antigravity");
        let newest_bin = newest_dir.join("antigravity");
        make_exec(&old_bin);
        make_exec(&new_bin);
        make_exec(&newest_bin);

        let installer = RemoteAgentInstaller::new(tmp.path().to_path_buf());
        let mut prefs = BTreeMap::new();
        prefs.insert("antigravity-acp".to_string(), "antigravity".to_string());
        let probed = installer.probe_installed_with_prefs(&["antigravity-acp".to_string()], &prefs);
        assert_eq!(probed.len(), 1);
        assert!(probed[0].installed);
        assert_eq!(probed[0].version.as_deref(), Some("1.10.0"));
        assert_eq!(
            probed[0].command.as_deref(),
            Some(newest_bin.to_string_lossy().as_ref())
        );

        // When only 1.5.2 is installed, probe still discovers it so UI can offer Update.
        fs::remove_dir_all(&new_dir).expect("remove 1.5.29");
        fs::remove_dir_all(&newest_dir).expect("remove 1.10.0");
        let fallback =
            installer.probe_installed_with_prefs(&["antigravity-acp".to_string()], &prefs);
        assert!(fallback[0].installed);
        assert_eq!(fallback[0].version.as_deref(), Some("1.5.2"));
        assert_eq!(
            fallback[0].command.as_deref(),
            Some(old_bin.to_string_lossy().as_ref())
        );
    }
}
