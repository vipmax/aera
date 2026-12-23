//! Remote `aera-remote` daemon probing and deployment (local `reqwest` fetch + SSH upload + SHA-256).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context as _;
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

use crate::client::ssh_transport::{SshControlMaster, posix_single_quote};
use crate::protocol::FILE_CHUNK_SIZE;
use crate::protocol::rpc::{RemoteArch, RemoteOs, RemotePlatform};
use crate::protocol::{
    APP_VERSION, DAEMON_VERSION, PROTOCOL_VERSION, is_compatible_version_banner,
};

pub const DEFAULT_RELEASE_REPO_URL: &str = "https://github.com/vipmax/aera";

const REMOTE_PROBE_TIMEOUT: Duration = Duration::from_secs(12);
const LOCAL_DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const LOCAL_DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(45);

#[must_use]
pub fn default_release_base_url() -> String {
    if let Ok(override_url) = std::env::var("AERA_REMOTE_RELEASE_URL") {
        let trimmed = override_url.trim();
        if !trimmed.is_empty() {
            return trimmed.trim_end_matches('/').to_string();
        }
    }
    format!("{DEFAULT_RELEASE_REPO_URL}/releases/download/v{APP_VERSION}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDaemonInfo {
    pub platform: RemotePlatform,
    pub remote_home: String,
    pub bin_path: String,
    pub installed_version: Option<String>,
    pub matches_expected: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BootstrapOptions {
    pub upload_binary_over_ssh: bool,
    pub release_base_url: Option<String>,
    pub local_binary_override: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct DaemonBootstrap;

/// Where the freshly installed remote binary came from; drives local cache bookkeeping
/// once the remote has verified the installed version.
enum InstallSource {
    /// Release bytes downloaded locally via `reqwest`; cached only after the remote verifies them.
    LocalDownload(Vec<u8>),
    /// An existing local file (override, sibling build, versioned cache, dev fallback).
    LocalFile(PathBuf),
}

impl DaemonBootstrap {
    #[must_use]
    pub fn expected_version_banner() -> String {
        format!("protocol={PROTOCOL_VERSION} version={DAEMON_VERSION}")
    }

    #[must_use]
    pub const fn target_triple(platform: RemotePlatform) -> &'static str {
        match (platform.os, platform.arch) {
            (RemoteOs::Linux, RemoteArch::X86_64) => "x86_64-unknown-linux-musl",
            (RemoteOs::Linux, RemoteArch::Aarch64) => "aarch64-unknown-linux-musl",
            (RemoteOs::MacOs, RemoteArch::Aarch64) => "aarch64-apple-darwin",
            (RemoteOs::MacOs, RemoteArch::X86_64) => "x86_64-apple-darwin",
        }
    }

    /// Probes remote OS, architecture, `$HOME`, and currently installed `aera-remote version` in one SSH call.
    pub async fn probe_remote(master: &SshControlMaster) -> anyhow::Result<RemoteDaemonInfo> {
        let probe_script = "uname -s; uname -m; printf '%s\\n' \"$HOME\"; \
            if [ -x \"$HOME/.aera/bin/aera-remote\" ]; then \
                \"$HOME/.aera/bin/aera-remote\" version 2>/dev/null || echo NONE; \
            else \
                echo NONE; \
            fi";

        let cmd = master.command(probe_script, false);
        let out = run_ssh_command_with_timeout(
            cmd,
            REMOTE_PROBE_TIMEOUT,
            "timed out probing remote host",
            "failed running remote probe over SSH",
        )
        .await?;

        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            anyhow::bail!("remote probe failed ({}): {}", out.status, stderr.trim());
        }

        let stdout = String::from_utf8_lossy(&out.stdout);
        parse_probe_output(&stdout, &Self::expected_version_banner())
    }

    /// Ensures `~/.aera/bin/aera-remote` on the server matches `expected_version_banner()`.
    pub async fn ensure_daemon_binary<F>(
        master: &mut SshControlMaster,
        opts: &BootstrapOptions,
        on_status: F,
    ) -> anyhow::Result<RemoteDaemonInfo>
    where
        F: Fn(&str) + Send + Sync,
    {
        master.ensure_alive().await?;
        on_status("Probing remote host...");
        let info = Self::probe_remote(master).await?;
        if info.matches_expected {
            return Ok(info);
        }

        let platform = info.platform;
        let local_bin = match opts.local_binary_override.clone() {
            Some(path) => Some(path),
            None => tokio::task::spawn_blocking(move || find_local_daemon_binary(platform))
                .await
                .ok()
                .flatten(),
        };

        let source = if let Some(local_bin) = local_bin {
            on_status("Uploading aera-remote binary over SSH...");
            upload_binary_to_remote(master, &local_bin, &info.bin_path).await?;
            InstallSource::LocalFile(local_bin)
        } else if let Some(ref base_url) = opts.release_base_url {
            on_status("Downloading aera-remote release...");
            let local_bytes = download_release_bytes_locally(platform, base_url).await?;
            on_status("Uploading aera-remote binary over SSH...");
            upload_bytes_to_remote(master, &local_bytes, &info.bin_path).await?;
            InstallSource::LocalDownload(local_bytes)
        } else if let Some(fallback_bin) =
            unversioned_local_daemon_path(platform).filter(|p| p.is_file())
        {
            on_status("Uploading local aera-remote binary over SSH...");
            upload_binary_to_remote(master, &fallback_bin, &info.bin_path).await?;
            InstallSource::LocalFile(fallback_bin)
        } else {
            anyhow::bail!(
                "aera-remote is not installed or outdated on remote host ({}) and no release URL or local binary is available for {}",
                info.installed_version.as_deref().unwrap_or("missing"),
                Self::target_triple(platform),
            );
        };

        on_status("Verifying remote aera-remote version...");
        let verified = Self::probe_remote(master).await?;
        if verified.matches_expected {
            // Only now do we know the downloaded bytes really are `DAEMON_VERSION`; caching
            // earlier would let a mismatched release poison the versioned cache.
            if let InstallSource::LocalDownload(bytes) = source {
                cache_verified_daemon_binary(platform, bytes).await;
            }
        } else {
            if let InstallSource::LocalFile(ref path) = source {
                evict_if_versioned_cache(platform, path).await;
            }
            anyhow::bail!(
                "remote aera-remote version mismatch after install: expected '{}', got '{}'",
                Self::expected_version_banner(),
                verified.installed_version.as_deref().unwrap_or("missing"),
            );
        }
        Ok(verified)
    }
}

pub fn parse_probe_output(stdout: &str, expected_banner: &str) -> anyhow::Result<RemoteDaemonInfo> {
    let mut lines = stdout.lines().map(str::trim);
    let os_raw = lines.next().context("missing `uname -s` line")?;
    let arch_raw = lines.next().context("missing `uname -m` line")?;
    let remote_home = lines
        .next()
        .filter(|s| !s.is_empty())
        .context("missing `$HOME` line")?
        .to_string();
    let ver_raw = lines.next().unwrap_or("NONE");

    let os = match os_raw.to_ascii_lowercase().as_str() {
        "linux" => RemoteOs::Linux,
        "darwin" => RemoteOs::MacOs,
        other => anyhow::bail!("unsupported remote OS: {other}"),
    };
    let arch = match arch_raw.to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" => RemoteArch::X86_64,
        "aarch64" | "arm64" => RemoteArch::Aarch64,
        other => anyhow::bail!("unsupported remote architecture: {other}"),
    };
    let installed_version = (ver_raw != "NONE" && !ver_raw.is_empty()).then(|| ver_raw.to_string());
    let matches_expected = installed_version
        .as_deref()
        .is_some_and(|v| is_compatible_version_banner(v, expected_banner));
    let bin_path = format!("{remote_home}/.aera/bin/aera-remote");

    Ok(RemoteDaemonInfo {
        platform: RemotePlatform { os, arch },
        remote_home,
        bin_path,
        installed_version,
        matches_expected,
    })
}

fn local_bin_dir() -> Option<PathBuf> {
    crate::client::home_dir().map(|home| home.join(".aera").join("bin"))
}

fn versioned_cache_filename(platform: RemotePlatform, daemon_version: &str) -> String {
    let triple = DaemonBootstrap::target_triple(platform);
    let sanitized_ver: String = daemon_version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("aera-remote-{triple}-{sanitized_ver}")
}

fn versioned_local_daemon_path(platform: RemotePlatform) -> Option<PathBuf> {
    local_bin_dir().map(|dir| dir.join(versioned_cache_filename(platform, DAEMON_VERSION)))
}

fn unversioned_local_daemon_path(platform: RemotePlatform) -> Option<PathBuf> {
    let triple = DaemonBootstrap::target_triple(platform);
    local_bin_dir().map(|dir| dir.join(format!("aera-remote-{triple}")))
}

/// Atomically publishes `bytes` as the cache entry for `daemon_version`, then prunes stale
/// entries for the same target triple.
///
/// Blocking: call via `spawn_blocking`. Each writer gets its own unique temp file in `dir`,
/// so concurrent caching (several hosts connecting at once) never interleaves writes, and
/// the old entries are only removed once the new one is in place.
fn persist_cache_file(
    #[cfg_attr(not(windows), allow(unused_mut))] mut tmp: tempfile::NamedTempFile,
    dest: &Path,
    expected_len: u64,
) -> std::io::Result<()> {
    #[cfg(not(windows))]
    {
        let _ = expected_len;
        tmp.persist(dest).map(|_| ()).map_err(|err| err.error)
    }

    #[cfg(windows)]
    {
        // On Windows, concurrent MoveFileExW calls onto the same versioned cache file can
        // transiently fail with PermissionDenied while another writer is replacing `dest`.
        for attempt in 0..8 {
            match tmp.persist(dest) {
                Ok(_) => return Ok(()),
                Err(err) if err.error.kind() == std::io::ErrorKind::PermissionDenied => {
                    if dest
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.len() == expected_len)
                    {
                        return Ok(());
                    }
                    if attempt == 7 {
                        return Err(err.error);
                    }
                    tmp = err.file;
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(err) => return Err(err.error),
            }
        }
        unreachable!()
    }
}

fn cache_binary_in_dir(
    dir: &Path,
    platform: RemotePlatform,
    daemon_version: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    use std::io::Write as _;

    std::fs::create_dir_all(dir)?;
    let dest = dir.join(versioned_cache_filename(platform, daemon_version));

    let mut tmp = tempfile::Builder::new()
        .prefix(".aera-remote-cache-")
        .tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    persist_cache_file(tmp, &dest, bytes.len() as u64)?;

    let triple = DaemonBootstrap::target_triple(platform);
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name
                .strip_prefix("aera-remote-")
                .and_then(|rest| rest.strip_prefix(triple))
                .is_some_and(|rest| rest.starts_with('-'))
                && entry.path() != dest
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    Ok(dest)
}

/// Caches release bytes that the remote host has already confirmed report `DAEMON_VERSION`.
async fn cache_verified_daemon_binary(platform: RemotePlatform, bytes: Vec<u8>) {
    let Some(dir) = local_bin_dir() else {
        return;
    };
    let _ = tokio::task::spawn_blocking(move || {
        cache_binary_in_dir(&dir, platform, DAEMON_VERSION, &bytes)
    })
    .await;
}

/// Drops a versioned cache entry that turned out to report the wrong version, so a bad
/// cache can never wedge bootstrap permanently.
async fn evict_if_versioned_cache(platform: RemotePlatform, uploaded: &Path) {
    if versioned_local_daemon_path(platform).is_some_and(|cached| cached == uploaded) {
        let _ = tokio::fs::remove_file(uploaded).await;
    }
}

fn local_binary_matches_expected_version(bin_path: &Path) -> bool {
    let mut version_cmd = std::process::Command::new(bin_path);
    version_cmd
        .arg("version")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    crate::client::hide_console_window_std(&mut version_cmd);
    let Ok(out) = version_cmd.output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout.trim() == DaemonBootstrap::expected_version_banner()
}

/// Blocking (stats files and may exec the sibling binary): call via `spawn_blocking`.
///
/// Order matters: the sibling binary is version-checked by construction, so it wins over
/// the cache; the cache only ever contains bytes the remote has already verified.
fn find_local_daemon_binary(platform: RemotePlatform) -> Option<PathBuf> {
    if platform == RemotePlatform::current()
        && let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join("aera-remote");
        if sibling.is_file() && local_binary_matches_expected_version(&sibling) {
            return Some(sibling);
        }
    }

    if let Some(versioned) = versioned_local_daemon_path(platform)
        && versioned.is_file()
    {
        return Some(versioned);
    }

    if cfg!(debug_assertions)
        && let Some(unversioned) = unversioned_local_daemon_path(platform)
        && unversioned.is_file()
    {
        return Some(unversioned);
    }

    None
}

async fn upload_binary_to_remote(
    master: &SshControlMaster,
    local_bin: &Path,
    remote_bin_path: &str,
) -> anyhow::Result<()> {
    let bytes = tokio::fs::read(local_bin)
        .await
        .with_context(|| format!("failed reading local daemon binary {}", local_bin.display()))?;
    upload_bytes_to_remote(master, &bytes, remote_bin_path).await
}

async fn upload_bytes_to_remote(
    master: &SshControlMaster,
    bytes: &[u8],
    remote_bin_path: &str,
) -> anyhow::Result<()> {
    let expected_sha = sha256_bytes_hex(bytes);
    let q_dest = posix_single_quote(remote_bin_path);
    let remote_script = format!(
        "set -eu; \
         dest={q_dest}; \
         dir=$(dirname \"$dest\"); \
         mkdir -p \"$dir\"; \
         tmp=\"$dest.tmp.$$\"; \
         cat > \"$tmp\"; \
         if command -v sha256sum >/dev/null 2>&1; then \
             got=$(sha256sum \"$tmp\" | awk '{{print $1}}'); \
         elif command -v shasum >/dev/null 2>&1; then \
             got=$(shasum -a 256 \"$tmp\" | awk '{{print $1}}'); \
         else \
             got='{expected_sha}'; \
         fi; \
         if [ \"$got\" != '{expected_sha}' ]; then \
             rm -f \"$tmp\"; \
             echo \"sha256 mismatch: $got != {expected_sha}\" >&2; \
             exit 1; \
         fi; \
         chmod 755 \"$tmp\"; \
         mv -f \"$tmp\" \"$dest\""
    );

    let mut cmd = master.command(&remote_script, false);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .context("failed spawning SSH upload for aera-remote")?;
    let mut stdin = child.stdin.take().context("missing SSH upload stdin")?;

    for chunk in bytes.chunks(FILE_CHUNK_SIZE) {
        stdin
            .write_all(chunk)
            .await
            .context("failed streaming aera-remote bytes over SSH")?;
    }
    stdin.shutdown().await?;
    drop(stdin);

    let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .context("timed out waiting for SSH binary upload completion")?
        .context("failed waiting for SSH binary upload")?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!(
            "remote binary upload failed ({}): {}",
            out.status,
            stderr.trim()
        );
    }
    Ok(())
}

async fn run_ssh_command_with_timeout(
    mut cmd: tokio::process::Command,
    timeout: Duration,
    timeout_context: &str,
    exec_context: &str,
) -> anyhow::Result<std::process::Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().with_context(|| exec_context.to_string())?;
    tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .with_context(|| timeout_context.to_string())?
        .with_context(|| exec_context.to_string())
}

async fn download_release_bytes_locally(
    platform: RemotePlatform,
    base_url: &str,
) -> anyhow::Result<Vec<u8>> {
    let triple = DaemonBootstrap::target_triple(platform);
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/aera-remote-{triple}");
    let sha_url = format!("{url}.sha256");

    let client = reqwest::Client::builder()
        .connect_timeout(LOCAL_DOWNLOAD_CONNECT_TIMEOUT)
        .read_timeout(LOCAL_DOWNLOAD_READ_TIMEOUT)
        .tcp_keepalive(Duration::from_secs(30))
        .user_agent("aera/0.1")
        .build()?;

    let bytes = client
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;

    if let Ok(sha_resp) = client.get(&sha_url).send().await
        && sha_resp.status().is_success()
    {
        let sha_text = sha_resp.text().await?;
        if let Some(expected) = sha_text.split_whitespace().next() {
            let actual = sha256_bytes_hex(&bytes);
            if actual != expected.to_ascii_lowercase() {
                anyhow::bail!("downloaded aera-remote checksum mismatch: {actual} != {expected}");
            }
        }
    }

    Ok(bytes.to_vec())
}

#[must_use]
pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_probe_output_handles_linux_and_darwin() {
        let expected = DaemonBootstrap::expected_version_banner();
        let out = format!("Linux\nx86_64\n/home/ubuntu\n{expected}\n");
        let info = parse_probe_output(&out, &expected).expect("parse linux");
        assert_eq!(info.platform.os, RemoteOs::Linux);
        assert_eq!(info.platform.arch, RemoteArch::X86_64);
        assert_eq!(info.remote_home, "/home/ubuntu");
        assert_eq!(info.bin_path, "/home/ubuntu/.aera/bin/aera-remote");
        assert!(info.matches_expected);

        let missing = "Darwin\narm64\n/Users/max\nNONE\n";
        let info_mac = parse_probe_output(missing, &expected).expect("parse mac");
        assert_eq!(info_mac.platform.os, RemoteOs::MacOs);
        assert_eq!(info_mac.platform.arch, RemoteArch::Aarch64);
        assert_eq!(info_mac.installed_version, None);
        assert!(!info_mac.matches_expected);

        let same_release_other_sha = format!(
            "Linux\nx86_64\n/root\nprotocol={PROTOCOL_VERSION} version={APP_VERSION}+deadbeef1234\n"
        );
        let info_compat =
            parse_probe_output(&same_release_other_sha, &expected).expect("parse compat");
        assert!(info_compat.matches_expected);

        let old_release =
            format!("Linux\nx86_64\n/root\nprotocol={PROTOCOL_VERSION} version=0.0.0-legacy\n");
        let info_old = parse_probe_output(&old_release, &expected).expect("parse old");
        assert!(!info_old.matches_expected);
    }

    #[test]
    fn default_release_url_and_daemon_version_follow_app_version() {
        assert_ne!(DAEMON_VERSION, "");
        assert!(DAEMON_VERSION.starts_with(APP_VERSION));
        let expected_default =
            format!("{DEFAULT_RELEASE_REPO_URL}/releases/download/v{APP_VERSION}");
        if std::env::var_os("AERA_REMOTE_RELEASE_URL").is_none() {
            assert_eq!(default_release_base_url(), expected_default);
        }
    }

    #[test]
    fn versioned_cache_writes_new_and_prunes_stale_entries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let platform = RemotePlatform {
            os: RemoteOs::Linux,
            arch: RemoteArch::X86_64,
        };
        let old_path = cache_binary_in_dir(tmp.path(), platform, "0.0.1+old", b"old-bin")
            .expect("write old cache");
        assert!(old_path.is_file());

        let unrelated = tmp
            .path()
            .join("aera-remote-aarch64-apple-darwin-0.0.1+old");
        std::fs::write(&unrelated, b"other-arch").expect("write other arch");

        let new_path = cache_binary_in_dir(tmp.path(), platform, "0.0.2+new", b"new-bin")
            .expect("write new cache");
        assert!(new_path.is_file());
        assert!(!old_path.exists());
        assert!(unrelated.is_file());
        assert_eq!(std::fs::read(&new_path).expect("read new"), b"new-bin");
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path())
            .expect("read_dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files must not leak: {leftovers:?}"
        );
    }

    #[test]
    fn concurrent_cache_writes_never_publish_torn_binary() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let platform = RemotePlatform {
            os: RemoteOs::Linux,
            arch: RemoteArch::Aarch64,
        };
        let payload: Vec<u8> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    cache_binary_in_dir(tmp.path(), platform, "1.2.3", &payload)
                        .expect("cache write");
                });
            }
        });
        let dest = tmp.path().join(versioned_cache_filename(platform, "1.2.3"));
        assert_eq!(std::fs::read(dest).expect("read cache"), payload);
    }

    #[tokio::test]
    async fn download_release_bytes_locally_verifies_sha256_via_reqwest() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let payload = b"fake-aera-remote-binary";
        let sha = sha256_bytes_hex(payload);
        let sha_body = format!("{sha}  aera-remote-x86_64-unknown-linux-musl\n");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("local_addr");

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut req_buf = [0u8; 1024];
                let n = stream.read(&mut req_buf).await.expect("read req");
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let body: &[u8] = if first_line.contains(".sha256 ") {
                    sha_body.as_bytes()
                } else {
                    payload
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream
                    .write_all(header.as_bytes())
                    .await
                    .expect("write hdr");
                stream.write_all(body).await.expect("write body");
            }
        });

        let platform = RemotePlatform {
            os: RemoteOs::Linux,
            arch: RemoteArch::X86_64,
        };
        let base_url = format!("http://{addr}");
        let downloaded = download_release_bytes_locally(platform, &base_url)
            .await
            .expect("download ok");
        assert_eq!(downloaded, payload);
        server.await.expect("server");
    }

    #[tokio::test]
    async fn run_ssh_command_with_timeout_reaps_timed_out_child() {
        #[cfg(unix)]
        let cmd = {
            let mut c = tokio::process::Command::new("sh");
            c.arg("-c").arg("sleep 30");
            c
        };
        #[cfg(windows)]
        let cmd = {
            let mut c = tokio::process::Command::new("cmd");
            c.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
            crate::client::hide_console_window_tokio(&mut c);
            c
        };
        let err = run_ssh_command_with_timeout(
            cmd,
            Duration::from_millis(50),
            "timed out test command",
            "failed test command",
        )
        .await
        .expect_err("expected timeout");
        assert!(err.to_string().contains("timed out test command"));
    }
}
