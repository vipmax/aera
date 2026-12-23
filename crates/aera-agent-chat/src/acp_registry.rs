//! ACP Registry client, binary downloader, and installed-agent persistence.
//!
//! Mirrors the ACP Registry manifest format from
//! `https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::Archive;
use tokio::io::AsyncWriteExt as _;
use zip::ZipArchive;

pub const DEFAULT_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
pub const REFRESH_THROTTLE: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ACPRegistryIndex {
    pub version: String,
    pub agents: Vec<ACPRegistryAgentEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ACPRegistryAgentEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub repository: Option<String>,
    pub website: Option<String>,
    pub authors: Option<Vec<String>>,
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub icon: Option<String>,
    pub distribution: ACPRegistryDistribution,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ACPRegistryDistribution {
    pub npx: Option<ACPRegistryNpxDistribution>,
    pub binary: Option<BTreeMap<String, ACPRegistryBinaryTarget>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ACPRegistryNpxDistribution {
    pub package: String,
    pub args: Option<Vec<String>>,
    pub env: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ACPRegistryBinaryTarget {
    pub archive: String,
    pub cmd: String,
    pub args: Option<Vec<String>>,
    pub sha256: Option<String>,
    pub env: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct InstalledAgent {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub provider: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub is_npx: bool,
    pub profile: Option<String>,
}

impl InstalledAgent {
    pub fn display_name(&self) -> String {
        if let Some(p) = self
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            format!("{} ({p})", self.name)
        } else {
            self.name.clone()
        }
    }

    pub fn profile_display_name(&self) -> String {
        self.profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Default")
            .to_string()
    }

    pub fn is_default_profile(&self) -> bool {
        self.profile
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    }

    pub fn root_agent_id(&self) -> String {
        crate::acp_profiles::root_agent_id(&self.id, self.profile.as_deref())
    }

    pub fn resolved_env(&self) -> BTreeMap<String, String> {
        crate::acp_profiles::resolve_environment(&self.env)
    }

    pub fn duplicating_with_profile(&self, profile_name: &str, existing_ids: &[String]) -> Self {
        let trimmed = profile_name.trim();
        let slug = crate::acp_profiles::sanitize_slug(if trimmed.is_empty() {
            "profile"
        } else {
            trimmed
        });
        let root_id = self.root_agent_id();
        let base_new_id = format!("{root_id}-{slug}");
        let mut new_id = base_new_id.clone();
        let mut suffix = 2usize;
        while existing_ids.contains(&new_id) {
            new_id = format!("{base_new_id}-{suffix}");
            suffix += 1;
        }

        let mut env = crate::acp_profiles::profile_environment(&root_id, &new_id);
        for (k, v) in &self.env {
            env.entry(k.clone()).or_insert_with(|| v.clone());
        }

        Self {
            id: new_id,
            name: self.name.clone(),
            version: self.version.clone(),
            description: self.description.clone(),
            provider: self.provider.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
            env,
            is_npx: self.is_npx,
            profile: if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            },
        }
    }
}

impl ACPRegistryAgentEntry {
    pub fn platform_key_for(os: &str, arch: &str) -> &'static str {
        match (os, arch) {
            ("macos" | "darwin", "aarch64" | "arm64") => "darwin-aarch64",
            ("macos" | "darwin", "x86_64" | "amd64") => "darwin-x86_64",
            ("linux", "aarch64" | "arm64") => "linux-aarch64",
            ("linux", "x86_64" | "amd64") => "linux-x86_64",
            ("windows", "x86_64" | "amd64") => "windows-x86_64",
            ("windows", "aarch64" | "arm64") => "windows-aarch64",
            _ => "unknown",
        }
    }

    pub fn current_platform_key() -> &'static str {
        Self::platform_key_for(std::env::consts::OS, std::env::consts::ARCH)
    }

    pub fn binary_target_for_platform(
        &self,
        platform_key: &str,
    ) -> Option<&ACPRegistryBinaryTarget> {
        self.distribution
            .binary
            .as_ref()
            .and_then(|map| map.get(platform_key))
    }

    pub fn current_platform_binary_target(&self) -> Option<&ACPRegistryBinaryTarget> {
        self.binary_target_for_platform(Self::current_platform_key())
    }

    pub fn is_supported_on_current_platform(&self) -> bool {
        self.current_platform_binary_target().is_some() || self.distribution.npx.is_some()
    }

    pub fn distribution_label(&self) -> &'static str {
        if self.current_platform_binary_target().is_some() {
            "Binary"
        } else if self.distribution.npx.is_some() {
            "npx"
        } else {
            "Unsupported"
        }
    }

    pub fn provider_name(&self) -> String {
        self.authors
            .as_ref()
            .and_then(|a| a.first())
            .cloned()
            .unwrap_or_else(|| "ACP Registry".to_string())
    }

    pub fn to_installed_agent(&self, binary_installed_path: Option<&Path>) -> InstalledAgent {
        if let Some(bin_path) = binary_installed_path {
            let target = self.current_platform_binary_target();
            return InstalledAgent {
                id: self.id.clone(),
                name: self.name.clone(),
                version: self.version.clone(),
                description: self.description.clone(),
                provider: self.provider_name(),
                command: bin_path.to_string_lossy().into_owned(),
                args: target.and_then(|t| t.args.clone()).unwrap_or_default(),
                env: target.and_then(|t| t.env.clone()).unwrap_or_default(),
                is_npx: false,
                profile: None,
            };
        }

        if let Some(npx) = &self.distribution.npx {
            let mut args = vec!["-y".to_string(), npx.package.clone()];
            if let Some(extra) = &npx.args {
                args.extend(extra.iter().cloned());
            }
            return InstalledAgent {
                id: self.id.clone(),
                name: self.name.clone(),
                version: self.version.clone(),
                description: self.description.clone(),
                provider: self.provider_name(),
                command: "npx".to_string(),
                args,
                env: npx.env.clone().unwrap_or_default(),
                is_npx: true,
                profile: None,
            };
        }

        if let Some(target) = self.current_platform_binary_target() {
            let expected =
                expected_executable_path(&default_bin_dir(), &self.id, &self.version, &target.cmd);
            return InstalledAgent {
                id: self.id.clone(),
                name: self.name.clone(),
                version: self.version.clone(),
                description: self.description.clone(),
                provider: self.provider_name(),
                command: expected.to_string_lossy().into_owned(),
                args: target.args.clone().unwrap_or_default(),
                env: target.env.clone().unwrap_or_default(),
                is_npx: false,
                profile: None,
            };
        }

        InstalledAgent {
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            description: self.description.clone(),
            provider: self.provider_name(),
            command: self.id.clone(),
            args: Vec::new(),
            env: BTreeMap::new(),
            is_npx: false,
            profile: None,
        }
    }
}

pub fn default_aera_dir() -> PathBuf {
    if let Some(home) = aera_ui::home_dir() {
        home.join("aera")
    } else {
        std::env::temp_dir().join("aera")
    }
}

pub fn default_bin_dir() -> PathBuf {
    default_aera_dir().join("bin")
}

pub fn default_registry_icons_dir() -> PathBuf {
    default_aera_dir().join("registry_icons")
}

pub fn cached_registry_icon_paths(
    agents: &[ACPRegistryAgentEntry],
    icons_dir: &Path,
) -> BTreeMap<String, PathBuf> {
    let mut map = BTreeMap::new();
    for entry in agents {
        let has_icon = entry
            .icon
            .as_deref()
            .map(str::trim)
            .is_some_and(|u| !u.is_empty());
        if !has_icon {
            continue;
        }
        let path = icons_dir.join(format!("{}.svg", sanitize_segment(&entry.id)));
        if path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            map.insert(entry.id.clone(), path);
        }
    }
    map
}

pub async fn download_registry_icons(
    agents: &[ACPRegistryAgentEntry],
    icons_dir: &Path,
) -> BTreeMap<String, PathBuf> {
    let mut result = cached_registry_icon_paths(agents, icons_dir);
    let pending: Vec<(String, String, PathBuf)> = agents
        .iter()
        .filter_map(|entry| {
            if result.contains_key(&entry.id) {
                return None;
            }
            let url = entry
                .icon
                .as_deref()
                .map(str::trim)
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))?
                .to_string();
            let path = icons_dir.join(format!("{}.svg", sanitize_segment(&entry.id)));
            Some((entry.id.clone(), url, path))
        })
        .collect();

    if pending.is_empty() {
        return result;
    }
    if fs::create_dir_all(icons_dir).is_err() {
        return result;
    }

    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("aera/0.1")
        .build()
    else {
        return result;
    };

    let mut set = tokio::task::JoinSet::new();
    for (id, url, path) in pending {
        let client = client.clone();
        set.spawn(async move {
            let resp = client.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let bytes = resp.bytes().await.ok()?;
            if bytes.is_empty() {
                return None;
            }
            let tmp_path = path.with_extension("svg.tmp");
            tokio::fs::write(&tmp_path, &bytes).await.ok()?;
            tokio::fs::rename(&tmp_path, &path).await.ok()?;
            Some((id, path))
        });
    }

    while let Some(joined) = set.join_next().await {
        if let Ok(Some((id, path))) = joined {
            result.insert(id, path);
        }
    }
    result
}

pub fn sanitize_segment(raw: &str) -> String {
    raw.replace(['/', '\\'], "_")
}

pub fn sanitize_cmd(cmd: &str) -> String {
    let trimmed = cmd.trim();
    trimmed
        .strip_prefix("./")
        .or_else(|| trimmed.strip_prefix(".\\"))
        .unwrap_or(trimmed)
        .to_string()
}

pub fn agent_bin_dir(base_bin_dir: &Path, agent_id: &str, version: &str) -> PathBuf {
    base_bin_dir
        .join(sanitize_segment(agent_id))
        .join(sanitize_segment(version))
}

pub fn expected_executable_path(
    base_bin_dir: &Path,
    agent_id: &str,
    version: &str,
    cmd: &str,
) -> PathBuf {
    agent_bin_dir(base_bin_dir, agent_id, version).join(sanitize_cmd(cmd))
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

static TOKIO_RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();

pub fn tokio_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    TOKIO_RT
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|err| format!("Failed to initialize Tokio runtime: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Runs a future on the shared Tokio runtime and bridges the result back via `async_channel`
/// so GPUI's executor can `.await` it directly.
pub async fn run_on_tokio<F, T>(fut: F) -> Result<T, String>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let rt = tokio_runtime()?;
    let (tx, rx) = async_channel::bounded(1);
    rt.spawn(async move {
        let res = fut.await;
        let _ = tx.send(res).await;
    });
    rx.recv()
        .await
        .map_err(|_| "Tokio worker task exited before sending result".to_string())
}

const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(60);

fn http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .user_agent("aera/0.1")
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

fn download_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .read_timeout(DOWNLOAD_READ_TIMEOUT)
        .tcp_keepalive(Duration::from_secs(30))
        .user_agent("aera/0.1")
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

pub fn is_cache_fresh(fetched_at_secs: u64) -> bool {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    now.saturating_sub(fetched_at_secs) < REFRESH_THROTTLE.as_secs()
}

pub async fn fetch_registry(
    registry_url: &str,
    cached: Vec<ACPRegistryAgentEntry>,
    cache_fresh: bool,
    force_refresh: bool,
) -> Result<Vec<ACPRegistryAgentEntry>, String> {
    if !force_refresh && !cached.is_empty() && cache_fresh {
        return Ok(cached);
    }

    let client = match http_client(Duration::from_secs(20)) {
        Ok(c) => c,
        Err(err) => {
            if !cached.is_empty() {
                return Ok(cached);
            }
            return Err(err);
        }
    };

    match client
        .get(registry_url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
    {
        Ok(response) => {
            let bytes = response
                .bytes()
                .await
                .map_err(|e| format!("Failed to read ACP registry response: {e}"))?;
            let index: ACPRegistryIndex = serde_json::from_slice(&bytes)
                .map_err(|e| format!("Failed to parse ACP registry JSON: {e}"))?;
            Ok(index.agents)
        }
        Err(err) => {
            if !cached.is_empty() {
                return Ok(cached);
            }
            Err(format!("Failed to fetch ACP registry: {err}"))
        }
    }
}

pub fn remove_agent_bin(bin_dir: &Path, agent_id: &str) {
    let agent_root = bin_dir.join(sanitize_segment(agent_id));
    if agent_root.exists() {
        let _ = fs::remove_dir_all(&agent_root);
    }
}

pub async fn install_agent(
    entry: &ACPRegistryAgentEntry,
    base_bin_dir: &Path,
    progress_tx: Option<async_channel::Sender<f32>>,
) -> Result<InstalledAgent, String> {
    if let Some(target) = entry.current_platform_binary_target() {
        let exe_path =
            install_binary(base_bin_dir, &entry.id, &entry.version, target, progress_tx).await?;
        Ok(entry.to_installed_agent(Some(&exe_path)))
    } else if entry.distribution.npx.is_some() {
        let env = entry
            .distribution
            .npx
            .as_ref()
            .and_then(|npx| npx.env.as_ref())
            .cloned()
            .unwrap_or_default();
        let npx_found = tokio::task::spawn_blocking(move || {
            crate::shell_env::find_executable_with_login_path("npx", &env).is_some()
        })
        .await
        .unwrap_or(false);
        if !npx_found {
            return Err(crate::shell_env::npx_install_error(&entry.name));
        }
        if let Some(tx) = &progress_tx {
            let _ = tx.try_send(1.0);
        }
        Ok(entry.to_installed_agent(None))
    } else {
        Err(format!(
            "Agent '{}' is not supported on {}",
            entry.name,
            ACPRegistryAgentEntry::current_platform_key()
        ))
    }
}

pub async fn install_binary(
    base_bin_dir: &Path,
    agent_id: &str,
    version: &str,
    target: &ACPRegistryBinaryTarget,
    progress_tx: Option<async_channel::Sender<f32>>,
) -> Result<PathBuf, String> {
    let target_dir = agent_bin_dir(base_bin_dir, agent_id, version);
    tokio::fs::create_dir_all(&target_dir)
        .await
        .map_err(|e| format!("Failed to create target directory: {e}"))?;

    let archive_name = target.archive.rsplit('/').next().unwrap_or("archive.bin");
    let temp_archive = target_dir.join(format!(
        ".aera-acp-{}-{}.part",
        std::process::id(),
        sanitize_segment(archive_name),
    ));

    let client = download_http_client()?;
    let mut response = client
        .get(&target.archive)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("Download failed: {e}"))?;

    {
        let total_bytes = response.content_length().filter(|&n| n > 0);
        let mut downloaded: u64 = 0;
        let mut last_reported: f32 = -1.0;
        let mut out_file = tokio::fs::File::create(&temp_archive)
            .await
            .map_err(|e| format!("Failed to create temp file: {e}"))?;
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(err) => {
                    drop(out_file);
                    let _ = tokio::fs::remove_file(&temp_archive).await;
                    return Err(format!("Failed to stream archive: {err}"));
                }
            };
            if let Err(err) = out_file.write_all(&chunk).await {
                drop(out_file);
                let _ = tokio::fs::remove_file(&temp_archive).await;
                return Err(format!("Failed to write downloaded archive: {err}"));
            }
            downloaded += chunk.len() as u64;
            if let Some(tx) = &progress_tx {
                let raw = if let Some(total) = total_bytes {
                    (downloaded as f64 / total as f64).min(1.0)
                } else {
                    let mb = downloaded as f64 / 1_048_576.0;
                    (1.0 - (-mb / 15.0).exp()).min(0.90)
                };
                let scaled = (raw as f32) * 0.88;
                if scaled - last_reported >= 0.005 || raw >= 0.99 {
                    last_reported = scaled;
                    let _ = tx.try_send(scaled);
                }
            }
        }
        let _ = out_file.flush().await;
    }
    if let Some(tx) = &progress_tx {
        let _ = tx.try_send(0.90);
    }

    let temp_for_extract = temp_archive.clone();
    let target_dir_clone = target_dir.clone();
    let target_clone = target.clone();
    let extract_res = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
        if let Some(expected_sha) = &target_clone.sha256 {
            let normalized = expected_sha.trim().to_ascii_lowercase();
            if !normalized.is_empty() {
                let actual = sha256_file_hex(&temp_for_extract)?;
                if actual != normalized {
                    return Err(format!(
                        "Checksum mismatch: expected {normalized}, got {actual}"
                    ));
                }
            }
        }

        let lower = target_clone.archive.to_ascii_lowercase();
        #[allow(clippy::case_sensitive_file_extension_comparisons)]
        if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            let file = fs::File::open(&temp_for_extract)
                .map_err(|e| format!("Failed to open tar.gz archive: {e}"))?;
            let decoder = GzDecoder::new(file);
            let mut archive = Archive::new(decoder);
            archive
                .unpack(&target_dir_clone)
                .map_err(|e| format!("Failed to extract tar.gz: {e}"))?;
        } else if std::path::Path::new(&lower)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            let file = fs::File::open(&temp_for_extract)
                .map_err(|e| format!("Failed to open zip archive: {e}"))?;
            let mut archive =
                ZipArchive::new(file).map_err(|e| format!("Failed to read zip: {e}"))?;
            archive
                .extract(&target_dir_clone)
                .map_err(|e| format!("Failed to extract zip: {e}"))?;
        } else {
            let dest = target_dir_clone.join(sanitize_cmd(&target_clone.cmd));
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create binary parent directory: {e}"))?;
            }
            if dest.exists() {
                let _ = fs::remove_file(&dest);
            }
            if fs::rename(&temp_for_extract, &dest).is_err() {
                fs::copy(&temp_for_extract, &dest)
                    .map_err(|e| format!("Failed to copy binary: {e}"))?;
            }
        }

        let exe_path = find_executable(&target_dir_clone, &target_clone.cmd).ok_or_else(|| {
            format!(
                "Downloaded executable '{}' not found in {}",
                target_clone.cmd,
                target_dir_clone.display()
            )
        })?;
        make_executable(&exe_path)?;
        Ok(exe_path)
    })
    .await
    .map_err(|e| format!("Extraction task panicked: {e}"))?;

    let _ = tokio::fs::remove_file(&temp_archive).await;
    if extract_res.is_ok()
        && let Some(tx) = &progress_tx
    {
        let _ = tx.try_send(1.0);
    }
    extract_res
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    {
        use std::fmt::Write as _;
        let mut hex = String::with_capacity(digest.len() * 2);
        for b in digest {
            let _ = write!(&mut hex, "{b:02x}");
        }
        Ok(hex)
    }
}

fn find_executable(dir: &Path, cmd: &str) -> Option<PathBuf> {
    let cleaned = sanitize_cmd(cmd);
    let direct = dir.join(&cleaned);
    if direct.is_file() {
        return Some(direct);
    }
    #[cfg(windows)]
    {
        if !cleaned.to_ascii_lowercase().ends_with(".exe") {
            let direct_exe = dir.join(format!("{cleaned}.exe"));
            if direct_exe.is_file() {
                return Some(direct_exe);
            }
        }
    }
    let cleaned_exe = format!("{cleaned}.exe");
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file()
                && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    #[cfg(windows)]
                    {
                        n.eq_ignore_ascii_case(&cleaned) || n.eq_ignore_ascii_case(&cleaned_exe)
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = &cleaned_exe;
                        n == cleaned
                    }
                })
            {
                return Some(path);
            }
        }
    }
    None
}

#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
fn make_executable(
    #[cfg_attr(not(unix), allow(unused_variables))] path: &Path,
) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)
            .map_err(|e| format!("Failed to stat {}: {e}", path.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)
            .map_err(|e| format!("Failed to chmod {}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_registry_json_and_converts_presets() {
        let json = r#"{
            "version": "1.0.0",
            "agents": [
                {
                    "id": "codex-acp",
                    "name": "Codex CLI",
                    "version": "0.1.0",
                    "description": "OpenAI Codex via ACP",
                    "authors": ["OpenAI"],
                    "distribution": {
                        "npx": {
                            "package": "@zed-industries/codex-acp",
                            "args": ["--acp"],
                            "env": { "FOO": "bar" }
                        }
                    }
                },
                {
                    "id": "claude-code-acp",
                    "name": "Claude Code",
                    "version": "0.2.0",
                    "description": "Anthropic Claude Code",
                    "authors": ["Anthropic"],
                    "distribution": {
                        "binary": {
                            "darwin-aarch64": {
                                "archive": "https://example.com/claude.tar.gz",
                                "cmd": "./claude-acp",
                                "args": ["--stdio"],
                                "sha256": "deadbeef"
                            }
                        }
                    }
                }
            ]
        }"#;

        let index: ACPRegistryIndex = serde_json::from_str(json).expect("valid registry json");
        assert_eq!(index.agents.len(), 2);

        let codex = &index.agents[0];
        let installed_codex = codex.to_installed_agent(None);
        assert_eq!(installed_codex.command, "npx");
        assert_eq!(
            installed_codex.args,
            vec!["-y", "@zed-industries/codex-acp", "--acp"]
        );
        assert!(installed_codex.is_npx);
        assert_eq!(
            installed_codex.env.get("FOO").map(String::as_str),
            Some("bar")
        );

        let claude = &index.agents[1];
        let installed_claude = claude.to_installed_agent(Some(Path::new("/tmp/claude-acp")));
        assert_eq!(installed_claude.command, "/tmp/claude-acp");
        assert!(!installed_claude.is_npx);
    }

    #[test]
    fn platform_key_for_maps_linux_and_darwin_targets() {
        assert_eq!(
            ACPRegistryAgentEntry::platform_key_for("linux", "x86_64"),
            "linux-x86_64"
        );
        assert_eq!(
            ACPRegistryAgentEntry::platform_key_for("linux", "aarch64"),
            "linux-aarch64"
        );
        assert_eq!(
            ACPRegistryAgentEntry::platform_key_for("macos", "aarch64"),
            "darwin-aarch64"
        );
        assert_eq!(
            ACPRegistryAgentEntry::platform_key_for("darwin", "arm64"),
            "darwin-aarch64"
        );
        assert_eq!(
            ACPRegistryAgentEntry::platform_key_for("windows", "x86_64"),
            "windows-x86_64"
        );
        assert_eq!(
            ACPRegistryAgentEntry::platform_key_for("windows", "aarch64"),
            "windows-aarch64"
        );
        assert_eq!(sanitize_cmd(r".\agent.exe"), "agent.exe");
        assert_eq!(sanitize_cmd("./agent"), "agent");
    }

    #[cfg(windows)]
    #[test]
    fn find_executable_resolves_windows_exe_and_case_insensitive_nested_binary() {
        let dir =
            std::env::temp_dir().join(format!("aera-registry-win-exec-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let nested = dir.join("bin");
        fs::create_dir_all(&nested).expect("mkdir bin");
        let exe = nested.join("MyAgent.EXE");
        fs::write(&exe, b"MZ").expect("write exe");

        assert_eq!(find_executable(&dir, r".\myagent"), Some(exe.clone()));
        assert_eq!(find_executable(&dir, "myagent.exe"), Some(exe));

        let _ = fs::remove_dir_all(&dir);
    }
}
