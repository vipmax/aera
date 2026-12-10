//! Remote `aera-remote` daemon probing and deployment (download or SSH upload + SHA-256).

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
use crate::protocol::{DAEMON_VERSION, PROTOCOL_VERSION};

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

        let mut cmd = master.command(probe_script, false);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let out = tokio::time::timeout(Duration::from_secs(12), cmd.output())
            .await
            .context("timed out probing remote host")?
            .context("failed running remote probe over SSH")?;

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

        if let Some(local_bin) = opts
            .local_binary_override
            .clone()
            .or_else(|| find_local_daemon_binary(info.platform))
        {
            on_status("Uploading aera-remote binary over SSH...");
            upload_binary_to_remote(master, &local_bin, &info.bin_path).await?;
        } else if !opts.upload_binary_over_ssh
            && let Some(ref base_url) = opts.release_base_url
        {
            on_status("Downloading aera-remote release on remote host...");
            if download_release_on_remote(master, info.platform, base_url, &info.bin_path)
                .await
                .is_err()
            {
                on_status("Remote download failed; fetching locally and uploading via SSH...");
                let local_bytes = download_release_bytes_locally(info.platform, base_url).await?;
                upload_bytes_to_remote(master, &local_bytes, &info.bin_path).await?;
            }
        } else if let Some(ref base_url) = opts.release_base_url {
            on_status("Fetching release locally and uploading aera-remote via SSH...");
            let local_bytes = download_release_bytes_locally(info.platform, base_url).await?;
            upload_bytes_to_remote(master, &local_bytes, &info.bin_path).await?;
        } else {
            anyhow::bail!(
                "aera-remote is not installed or outdated on remote host ({}) and no release URL or local binary is available for {}",
                info.installed_version.as_deref().unwrap_or("missing"),
                Self::target_triple(info.platform),
            );
        }

        on_status("Verifying remote aera-remote version...");
        let verified = Self::probe_remote(master).await?;
        if !verified.matches_expected {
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
        .is_some_and(|v| v == expected_banner.trim());
    let bin_path = format!("{remote_home}/.aera/bin/aera-remote");

    Ok(RemoteDaemonInfo {
        platform: RemotePlatform { os, arch },
        remote_home,
        bin_path,
        installed_version,
        matches_expected,
    })
}

fn find_local_daemon_binary(platform: RemotePlatform) -> Option<PathBuf> {
    let triple = DaemonBootstrap::target_triple(platform);
    if let Some(home) = std::env::var_os("HOME") {
        let cached = PathBuf::from(home)
            .join(".aera")
            .join("bin")
            .join(format!("aera-remote-{triple}"));
        if cached.is_file() {
            return Some(cached);
        }
    }

    if platform == RemotePlatform::current()
        && let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join("aera-remote");
        if sibling.is_file() {
            return Some(sibling);
        }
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

async fn download_release_on_remote(
    master: &SshControlMaster,
    platform: RemotePlatform,
    base_url: &str,
    remote_bin_path: &str,
) -> anyhow::Result<()> {
    let triple = DaemonBootstrap::target_triple(platform);
    let base = base_url.trim_end_matches('/');
    let archive_url = format!("{base}/aera-remote-{triple}.tar.gz");
    let sha_url = format!("{archive_url}.sha256");

    let q_dest = posix_single_quote(remote_bin_path);
    let q_archive_url = posix_single_quote(&archive_url);
    let q_sha_url = posix_single_quote(&sha_url);

    let script = format!(
        "set -eu; \
         dest={q_dest}; \
         dir=$(dirname \"$dest\"); \
         mkdir -p \"$dir\"; \
         work=$(mktemp -d \"$dir/.bootstrap.XXXXXX\"); \
         trap 'rm -rf \"$work\"' EXIT; \
         if command -v curl >/dev/null 2>&1; then \
             curl -fsSL {q_archive_url} -o \"$work/pkg.tar.gz\"; \
             curl -fsSL {q_sha_url} -o \"$work/pkg.sha256\"; \
         elif command -v wget >/dev/null 2>&1; then \
             wget -qO \"$work/pkg.tar.gz\" {q_archive_url}; \
             wget -qO \"$work/pkg.sha256\" {q_sha_url}; \
         else \
             echo 'neither curl nor wget found on remote host' >&2; \
             exit 1; \
         fi; \
         expected=$(awk '{{print tolower($1)}}' \"$work/pkg.sha256\"); \
         if command -v sha256sum >/dev/null 2>&1; then \
             got=$(sha256sum \"$work/pkg.tar.gz\" | awk '{{print tolower($1)}}'); \
         elif command -v shasum >/dev/null 2>&1; then \
             got=$(shasum -a 256 \"$work/pkg.tar.gz\" | awk '{{print tolower($1)}}'); \
         else \
             echo 'no sha256 verifier on remote host' >&2; \
             exit 1; \
         fi; \
         if [ \"$got\" != \"$expected\" ]; then \
             echo \"checksum mismatch: $got != $expected\" >&2; \
             exit 1; \
         fi; \
         tar -xzf \"$work/pkg.tar.gz\" -C \"$work\"; \
         bin=$(find \"$work\" -type f -name aera-remote | head -n 1); \
         test -n \"$bin\"; \
         chmod 755 \"$bin\"; \
         mv -f \"$bin\" \"$dest\""
    );

    let mut cmd = master.command(&script, false);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = tokio::time::timeout(Duration::from_secs(90), cmd.output())
        .await
        .context("timed out downloading release on remote host")?
        .context("failed executing remote download script")?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!(
            "remote release download failed ({}): {}",
            out.status,
            stderr.trim()
        );
    }
    Ok(())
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
        .timeout(Duration::from_secs(90))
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
    }
}
