//! Background update check, checksum verification, and in-app installer (macOS DMG / Windows ZIP / Linux tar.gz).

use std::ffi::OsStr;
use std::fmt;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
#[cfg(target_os = "macos")]
use std::time::{SystemTime, UNIX_EPOCH};

use futures::AsyncReadExt as _;
use gpui::SharedString;
use gpui::http_client::{AsyncBody, HttpClient, RedirectPolicy, RequestTimeout, http};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_LATEST_RELEASE_URL: &str = "https://api.github.com/repos/vipmax/aera/releases/latest";
const ALLOWED_RELEASE_URL_PREFIX: &str = "https://github.com/vipmax/aera/";
const ALLOWED_API_ASSET_PREFIX: &str = "https://api.github.com/repos/vipmax/aera/releases/assets/";
const CHECK_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_RELEASE_JSON_BYTES: usize = 512 * 1024;
const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
const MAX_DMG_BYTES: usize = 128 * 1024 * 1024;
const PROGRESS_CHUNK_STEP_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// Parses `v1.2.3` or `1.2.3` (stripping optional `-pre` / `+build` suffixes) in O(n) time and O(1) space.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let core = without_v.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = match parts.next() {
            Some(p) => p.parse::<u64>().ok()?,
            None => 0,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: SharedString,
    pub api_url: SharedString,
    pub browser_url: SharedString,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: SharedString,
    pub url: SharedString,
    pub dmg_asset: Option<ReleaseAsset>,
    pub checksums_asset: Option<ReleaseAsset>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(AvailableUpdate),
    Installing {
        update: AvailableUpdate,
        stage: SharedString,
        progress: Option<f32>,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    },
    ReadyToRestart {
        update: AvailableUpdate,
        target_app: PathBuf,
    },
    Failed {
        message: SharedString,
        update: Option<AvailableUpdate>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum UpdateCheckResult {
    UpToDate,
    UpdateAvailable(AvailableUpdate),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateError {
    AuthRequired(u16),
    HttpStatus(u16),
    Message(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthRequired(status) => write!(
                f,
                "GitHub returned HTTP {status} (if the repo is private, sign in with `gh auth login` or set GITHUB_TOKEN)"
            ),
            Self::HttpStatus(status) => write!(f, "GitHub returned HTTP {status}"),
            Self::Message(msg) => f.write_str(msg),
        }
    }
}

#[derive(Deserialize)]
struct GitHubReleaseAsset {
    name: String,
    url: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Deserialize)]
struct GitHubLatestRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubReleaseAsset>,
}

pub const fn target_dmg_suffix() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "-macos-arm64.dmg"
    }
    #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
    {
        "-macos-x86_64.dmg"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "-windows-arm64.zip"
    }
    #[cfg(all(target_os = "windows", not(target_arch = "aarch64")))]
    {
        "-windows-x86_64.zip"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "-linux-arm64.tar.gz"
    }
    #[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
    {
        "-linux-x86_64.tar.gz"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        "-linux-x86_64.tar.gz"
    }
}

fn is_valid_asset_urls(api_url: &str, browser_url: &str, allow_local_http: bool) -> bool {
    let api_ok = api_url.starts_with(ALLOWED_API_ASSET_PREFIX)
        || (allow_local_http && api_url.starts_with("http://127.0.0.1:"));
    let browser_ok = browser_url.starts_with(ALLOWED_RELEASE_URL_PREFIX)
        || (allow_local_http && browser_url.starts_with("http://127.0.0.1:"));
    api_ok && browser_ok
}

fn is_allowed_redirect_url(url: &str, allow_local_http: bool) -> bool {
    if allow_local_http && url.starts_with("http://127.0.0.1:") {
        return true;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', ':']).next().unwrap_or("");
    host == "github.com" || host == "api.github.com" || host.ends_with(".githubusercontent.com")
}

/// Parses GitHub's `/releases/latest` JSON payload and returns an update outcome when valid.
///
/// # Errors
///
/// Returns an error if `current_version` is invalid, the JSON payload is malformed, or the release URL is untrusted.
pub fn parse_latest_release_result(
    current_version: &str,
    body: &[u8],
) -> Result<UpdateCheckResult, UpdateError> {
    parse_latest_release_result_inner(current_version, body, false)
}

/// Compatibility helper returning `Some(update)` only when a newer stable release exists.
#[cfg_attr(not(test), allow(dead_code))]
pub fn parse_latest_release(current_version: &str, body: &[u8]) -> Option<AvailableUpdate> {
    match parse_latest_release_result(current_version, body) {
        Ok(UpdateCheckResult::UpdateAvailable(update)) => Some(update),
        _ => None,
    }
}

fn is_aera_dmg_asset(name: &str, dmg_suffix: &str) -> bool {
    (name.starts_with("Aera-") || name.starts_with("aera-"))
        && !name.starts_with("aera-remote-")
        && name.ends_with(dmg_suffix)
}

fn parse_latest_release_result_inner(
    current_version: &str,
    body: &[u8],
    allow_local_http: bool,
) -> Result<UpdateCheckResult, UpdateError> {
    let current = SemVer::parse(current_version).ok_or_else(|| {
        UpdateError::Message(format!("invalid current version: {current_version}"))
    })?;
    let release: GitHubLatestRelease = serde_json::from_slice(body)
        .map_err(|err| UpdateError::Message(format!("invalid release JSON: {err}")))?;
    if release.draft || release.prerelease {
        return Ok(UpdateCheckResult::UpToDate);
    }
    let Some(latest) = SemVer::parse(&release.tag_name) else {
        return Ok(UpdateCheckResult::UpToDate);
    };
    if latest <= current {
        return Ok(UpdateCheckResult::UpToDate);
    }
    if !(release.html_url.starts_with(ALLOWED_RELEASE_URL_PREFIX)
        || (allow_local_http && release.html_url.starts_with("http://127.0.0.1:")))
    {
        return Err(UpdateError::Message(
            "unexpected release URL returned by GitHub".to_string(),
        ));
    }

    let dmg_suffix = target_dmg_suffix();
    let dmg_asset = release
        .assets
        .iter()
        .find(|asset| {
            is_aera_dmg_asset(&asset.name, dmg_suffix)
                && is_valid_asset_urls(&asset.url, &asset.browser_download_url, allow_local_http)
        })
        .map(|asset| ReleaseAsset {
            name: asset.name.clone().into(),
            api_url: asset.url.clone().into(),
            browser_url: asset.browser_download_url.clone().into(),
            size: asset.size.filter(|&n| n > 0),
        });

    let checksums_asset = release
        .assets
        .iter()
        .find(|asset| {
            asset.name == "SHA256SUMS.txt"
                && is_valid_asset_urls(&asset.url, &asset.browser_download_url, allow_local_http)
        })
        .map(|asset| ReleaseAsset {
            name: asset.name.clone().into(),
            api_url: asset.url.clone().into(),
            browser_url: asset.browser_download_url.clone().into(),
            size: asset.size.filter(|&n| n > 0),
        });

    Ok(UpdateCheckResult::UpdateAvailable(AvailableUpdate {
        version: format!("{}.{}.{}", latest.major, latest.minor, latest.patch).into(),
        url: release.html_url.into(),
        dmg_asset,
        checksums_asset,
    }))
}

/// Resolves a GitHub token from `GH_TOKEN`/`GITHUB_TOKEN` or `gh auth token` (blocking subprocess; call off UI thread).
pub fn resolve_github_token() -> Option<String> {
    for key in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    #[cfg(windows)]
    let candidates: &[&str] = &["gh", "gh.exe"];
    #[cfg(not(windows))]
    let candidates: &[&str] = &["gh", "/opt/homebrew/bin/gh", "/usr/local/bin/gh"];

    for gh_bin in candidates {
        let mut cmd = Command::new(gh_bin);
        aera_ui::hide_console_window(&mut cmd);
        let Ok(output) = cmd
            .args(["auth", "token"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if output.status.success()
            && let Ok(token) = std::str::from_utf8(&output.stdout)
        {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn content_length_from_headers(headers: &http::HeaderMap) -> Option<u64> {
    headers
        .get(http::header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
}

async fn read_limited_body(body: &mut AsyncBody, max_bytes: usize) -> Result<Vec<u8>, UpdateError> {
    read_limited_body_with_progress(body, max_bytes, None, None).await
}

async fn read_limited_body_with_progress(
    body: &mut AsyncBody,
    max_bytes: usize,
    expected_total_bytes: Option<u64>,
    mut on_progress: Option<&mut (dyn FnMut(u64, Option<u64>) + '_)>,
) -> Result<Vec<u8>, UpdateError> {
    let initial_cap = expected_total_bytes
        .and_then(|n| usize::try_from(n).ok())
        .map_or_else(|| max_bytes.min(16 * 1024), |n| n.min(max_bytes));
    let mut out = Vec::with_capacity(initial_cap);
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_reported_bytes: u64 = 0;
    let mut last_reported_pct: Option<u64> = None;

    if let Some(cb) = &mut on_progress {
        cb(0, expected_total_bytes);
    }

    loop {
        let n = body
            .read(&mut buf)
            .await
            .map_err(|err| UpdateError::Message(format!("failed to read HTTP response: {err}")))?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err(UpdateError::Message(format!(
                "response exceeded {max_bytes} byte limit"
            )));
        }
        out.extend_from_slice(&buf[..n]);
        downloaded = out.len() as u64;

        if let Some(cb) = &mut on_progress {
            let pct = expected_total_bytes
                .filter(|&t| t > 0)
                .map(|t| (downloaded.saturating_mul(100) / t).min(100));
            let byte_step =
                downloaded.saturating_sub(last_reported_bytes) >= PROGRESS_CHUNK_STEP_BYTES;
            let pct_changed = pct.is_some() && pct != last_reported_pct;
            if byte_step || pct_changed {
                last_reported_bytes = downloaded;
                last_reported_pct = pct;
                cb(downloaded, expected_total_bytes);
            }
        }
    }

    if let Some(cb) = &mut on_progress
        && downloaded != last_reported_bytes
    {
        cb(downloaded, expected_total_bytes.or(Some(downloaded)));
    }

    Ok(out)
}

async fn check_for_update_at(
    http_client: Arc<dyn HttpClient>,
    url: &str,
    current_version: &str,
    token: Option<&str>,
    allow_local_http: bool,
) -> Result<UpdateCheckResult, UpdateError> {
    let mut builder = http::Request::builder()
        .method("GET")
        .uri(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .extension(RequestTimeout(CHECK_REQUEST_TIMEOUT));
    if let Some(tok) = token {
        builder = builder.header("Authorization", format!("Bearer {tok}"));
    }
    let request = builder
        .body(AsyncBody::empty())
        .map_err(|err| UpdateError::Message(format!("failed to build request: {err}")))?;

    let mut response = http_client
        .send(request)
        .await
        .map_err(|err| UpdateError::Message(format!("request failed: {err}")))?;
    let status = response.status().as_u16();
    if matches!(status, 401 | 403 | 404) {
        return Err(UpdateError::AuthRequired(status));
    }
    if !response.status().is_success() {
        return Err(UpdateError::HttpStatus(status));
    }

    let body = read_limited_body(response.body_mut(), MAX_RELEASE_JSON_BYTES).await?;
    parse_latest_release_result_inner(current_version, &body, allow_local_http)
}

/// Checks GitHub Releases for a newer version, transparently retrying with a local GitHub token
/// if the repository is private or unauthenticated access is rejected.
///
/// # Errors
///
/// Returns an error if the HTTP request fails, authentication is rejected, or the release payload is invalid.
pub async fn check_for_update(
    http_client: Arc<dyn HttpClient>,
    current_version: &str,
    background: &gpui::BackgroundExecutor,
) -> Result<UpdateCheckResult, UpdateError> {
    check_for_update_with_fallback(
        http_client,
        GITHUB_LATEST_RELEASE_URL,
        current_version,
        background,
        false,
    )
    .await
}

async fn check_for_update_with_fallback(
    http_client: Arc<dyn HttpClient>,
    url: &str,
    current_version: &str,
    background: &gpui::BackgroundExecutor,
    allow_local_http: bool,
) -> Result<UpdateCheckResult, UpdateError> {
    match check_for_update_at(
        http_client.clone(),
        url,
        current_version,
        None,
        allow_local_http,
    )
    .await
    {
        Err(err @ UpdateError::AuthRequired(_)) => {
            let token = background.spawn(async { resolve_github_token() }).await;
            let Some(token) = token else {
                return Err(err);
            };
            check_for_update_at(
                http_client,
                url,
                current_version,
                Some(&token),
                allow_local_http,
            )
            .await
        }
        other => other,
    }
}

async fn download_bytes_unauthenticated(
    http_client: Arc<dyn HttpClient>,
    url: &str,
    max_bytes: usize,
    hint_total_bytes: Option<u64>,
    on_progress: Option<&mut (dyn FnMut(u64, Option<u64>) + '_)>,
) -> Result<Vec<u8>, UpdateError> {
    let request = http::Request::builder()
        .method("GET")
        .uri(url)
        .extension(RedirectPolicy::FollowLimit(5))
        .extension(RequestTimeout(DOWNLOAD_REQUEST_TIMEOUT))
        .body(AsyncBody::empty())
        .map_err(|err| UpdateError::Message(format!("failed to build download request: {err}")))?;

    let mut response = http_client
        .send(request)
        .await
        .map_err(|err| UpdateError::Message(format!("download request failed: {err}")))?;
    let status = response.status().as_u16();
    if matches!(status, 401 | 403 | 404) {
        return Err(UpdateError::AuthRequired(status));
    }
    if !response.status().is_success() {
        return Err(UpdateError::HttpStatus(status));
    }
    let expected_total = content_length_from_headers(response.headers()).or(hint_total_bytes);
    read_limited_body_with_progress(response.body_mut(), max_bytes, expected_total, on_progress)
        .await
}

async fn download_bytes_authenticated(
    http_client: Arc<dyn HttpClient>,
    api_url: &str,
    token: &str,
    max_bytes: usize,
    hint_total_bytes: Option<u64>,
    allow_local_http: bool,
    on_progress: Option<&mut (dyn FnMut(u64, Option<u64>) + '_)>,
) -> Result<Vec<u8>, UpdateError> {
    let request = http::Request::builder()
        .method("GET")
        .uri(api_url)
        .header("Accept", "application/octet-stream")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("Authorization", format!("Bearer {token}"))
        .extension(RedirectPolicy::NoFollow)
        .extension(RequestTimeout(DOWNLOAD_REQUEST_TIMEOUT))
        .body(AsyncBody::empty())
        .map_err(|err| UpdateError::Message(format!("failed to build asset request: {err}")))?;

    let mut response = http_client
        .send(request)
        .await
        .map_err(|err| UpdateError::Message(format!("asset request failed: {err}")))?;
    let status = response.status();
    let status_code = status.as_u16();
    if status.is_redirection() {
        let location = response
            .headers()
            .get(http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| UpdateError::Message("asset redirect missing Location".to_string()))?;
        if !is_allowed_redirect_url(location, allow_local_http) {
            return Err(UpdateError::Message(
                "refusing redirect to untrusted asset host".to_string(),
            ));
        }
        return download_bytes_unauthenticated(
            http_client,
            location,
            max_bytes,
            hint_total_bytes,
            on_progress,
        )
        .await;
    }
    if matches!(status_code, 401 | 403 | 404) {
        return Err(UpdateError::AuthRequired(status_code));
    }
    if !status.is_success() {
        return Err(UpdateError::HttpStatus(status_code));
    }
    let expected_total = content_length_from_headers(response.headers()).or(hint_total_bytes);
    read_limited_body_with_progress(response.body_mut(), max_bytes, expected_total, on_progress)
        .await
}

async fn download_asset_bytes(
    http_client: Arc<dyn HttpClient>,
    asset: &ReleaseAsset,
    cached_token: &mut Option<String>,
    max_bytes: usize,
    background: &gpui::BackgroundExecutor,
    allow_local_http: bool,
    on_progress: Option<&mut (dyn FnMut(u64, Option<u64>) + '_)>,
) -> Result<Vec<u8>, UpdateError> {
    if let Some(tok) = cached_token.as_deref() {
        return download_bytes_authenticated(
            http_client,
            asset.api_url.as_ref(),
            tok,
            max_bytes,
            asset.size,
            allow_local_http,
            on_progress,
        )
        .await;
    }

    let mut on_progress = on_progress;
    let first_attempt = download_bytes_unauthenticated(
        http_client.clone(),
        asset.browser_url.as_ref(),
        max_bytes,
        asset.size,
        on_progress
            .as_deref_mut()
            .map(|cb| cb as &mut dyn FnMut(u64, Option<u64>)),
    )
    .await;
    match first_attempt {
        Err(err @ UpdateError::AuthRequired(_)) => {
            let token = background.spawn(async { resolve_github_token() }).await;
            let Some(token) = token else {
                return Err(err);
            };
            *cached_token = Some(token.clone());
            download_bytes_authenticated(
                http_client,
                asset.api_url.as_ref(),
                &token,
                max_bytes,
                asset.size,
                allow_local_http,
                on_progress,
            )
            .await
        }
        other => other,
    }
}

/// Parses a `shasum -a 256` line matching `asset_name` into a 32-byte digest with minimal work.
pub fn parse_sha256_for_asset(checksums_text: &str, asset_name: &str) -> Option<[u8; 32]> {
    for line in checksums_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hex_digest) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let clean_name = raw_name.strip_prefix('*').unwrap_or(raw_name);
        let base_match = clean_name == asset_name
            || Path::new(clean_name).file_name() == Some(OsStr::new(asset_name));
        if !base_match {
            continue;
        }
        return decode_hex_32(hex_digest);
    }
    None
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out[idx] = (hi << 4) | lo;
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn verify_sha256(data: &[u8], expected: &[u8; 32]) -> bool {
    let actual = Sha256::digest(data);
    actual.as_slice() == expected
}

/// Strips Windows verbatim path prefixes (`\\?\` and `\\?\UNC\`) so external launchers
/// such as PowerShell `Start-Process` accept the path cleanly.
#[cfg(any(target_os = "windows", test))]
fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc_rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        return PathBuf::from(format!(r"\\{unc_rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

#[cfg(any(target_os = "windows", test))]
fn windows_exe_file_name(target_exe: &Path) -> &str {
    target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("aera.exe")
}

#[cfg(any(target_os = "windows", test))]
fn windows_staged_path(parent_dir: &Path, target_exe: &Path, pid: u32) -> PathBuf {
    parent_dir.join(format!(
        "{}.staged-{pid}",
        windows_exe_file_name(target_exe)
    ))
}

#[cfg(any(target_os = "windows", test))]
fn windows_backup_path(parent_dir: &Path, target_exe: &Path, pid: u32) -> PathBuf {
    parent_dir.join(format!("{}.old-{pid}", windows_exe_file_name(target_exe)))
}

#[cfg(any(target_os = "windows", test))]
fn matches_windows_artifact_prefix(file_name: &str, prefix: &str) -> bool {
    if file_name.len() <= prefix.len() {
        return false;
    }
    let Some((head, tail)) = file_name.split_at_checked(prefix.len()) else {
        return false;
    };
    if !head.eq_ignore_ascii_case(prefix) {
        return false;
    }
    tail.eq_ignore_ascii_case(".old")
        || tail
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case(".old-"))
        || tail
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case(".staged-"))
}

#[cfg(any(target_os = "windows", test))]
fn is_stale_windows_update_artifact(file_name: &str, exe_name: &str) -> bool {
    matches_windows_artifact_prefix(file_name, exe_name)
        || (!exe_name.eq_ignore_ascii_case("aera.exe")
            && matches_windows_artifact_prefix(file_name, "aera.exe"))
}

#[cfg(any(target_os = "windows", test))]
fn cleanup_stale_windows_update_artifacts_in(target_exe: &Path) {
    let Some(parent_dir) = target_exe.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return;
    };
    let exe_name = windows_exe_file_name(target_exe);
    let Ok(entries) = fs::read_dir(parent_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if is_stale_windows_update_artifact(name_str, exe_name) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Best-effort cleanup of leftover temporary updater artifacts (Windows `.old-*` / `.staged-*` binaries).
#[cfg(target_os = "windows")]
pub fn cleanup_stale_update_artifacts() {
    let target = resolve_install_target();
    cleanup_stale_windows_update_artifacts_in(&target);
}

/// Determines the installation target path (`.app` bundle on macOS, `aera.exe` on Windows).
pub fn resolve_install_target() -> PathBuf {
    let exe = std::env::current_exe().ok();
    resolve_install_target_from(exe.as_deref())
}

fn resolve_install_target_from(exe_path: Option<&Path>) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(exe) = exe_path
            && let Some(macos_dir) = exe.parent()
            && macos_dir.file_name() == Some(OsStr::new("MacOS"))
            && let Some(contents_dir) = macos_dir.parent()
            && contents_dir.file_name() == Some(OsStr::new("Contents"))
            && let Some(bundle_dir) = contents_dir.parent()
            && bundle_dir.extension() == Some(OsStr::new("app"))
            && !bundle_dir.starts_with("/Volumes")
        {
            return bundle_dir.to_path_buf();
        }
        PathBuf::from("/Applications/Aera.app")
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(exe) = exe_path {
            return strip_windows_verbatim_prefix(exe);
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(local_app_data).join("Aera").join("aera.exe");
        }
        PathBuf::from("aera.exe")
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        exe_path.map_or_else(|| PathBuf::from("aera"), Path::to_path_buf)
    }
}

#[cfg(target_os = "macos")]
struct TempUpdateDir {
    path: PathBuf,
    mount_point: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
impl TempUpdateDir {
    fn create() -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("aera-update-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path)
            .map_err(|err| format!("failed to create temp directory: {err}"))?;
        Ok(Self {
            path,
            mount_point: None,
        })
    }

    fn detach(&mut self) {
        if let Some(mnt) = self.mount_point.take() {
            let _ = Command::new("/usr/bin/hdiutil")
                .args(["detach", "-quiet"])
                .arg(&mnt)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for TempUpdateDir {
    fn drop(&mut self) {
        self.detach();
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(target_os = "macos")]
fn run_checked(program: &str, args: &[&OsStr], label: &str) -> Result<(), String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("{label} failed to launch: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    if detail.is_empty() {
        Err(format!("{label} exited with {}", output.status))
    } else {
        Err(format!("{label}: {detail}"))
    }
}

#[cfg(target_os = "macos")]
fn install_dmg_bytes_blocking(
    dmg_bytes: &[u8],
    dmg_name: &str,
    target_app: &Path,
) -> Result<(), String> {
    let Some(parent_dir) = target_app.parent() else {
        return Err(format!("invalid install path: {}", target_app.display()));
    };
    if !parent_dir.is_dir() {
        fs::create_dir_all(parent_dir).map_err(|err| {
            format!(
                "cannot create target directory {}: {err}",
                parent_dir.display()
            )
        })?;
    }

    let mut temp = TempUpdateDir::create()?;
    let dmg_path = temp.path.join(dmg_name);
    fs::write(&dmg_path, dmg_bytes).map_err(|err| format!("failed to write DMG: {err}"))?;

    let mnt_dir = temp.path.join("mnt");
    fs::create_dir_all(&mnt_dir).map_err(|err| format!("failed to create mount point: {err}"))?;

    run_checked(
        "/usr/bin/hdiutil",
        &[
            OsStr::new("attach"),
            dmg_path.as_os_str(),
            OsStr::new("-nobrowse"),
            OsStr::new("-readonly"),
            OsStr::new("-mountpoint"),
            mnt_dir.as_os_str(),
            OsStr::new("-quiet"),
        ],
        "hdiutil attach",
    )?;
    temp.mount_point = Some(mnt_dir.clone());

    let mounted_app = mnt_dir.join("Aera.app");
    if !mounted_app.join("Contents/MacOS/aera").is_file() {
        return Err("downloaded DMG does not contain Aera.app".to_string());
    }

    let pid = std::process::id();
    let staged_app = parent_dir.join(format!(".Aera.app.staged-{pid}"));
    if staged_app.exists() {
        let _ = fs::remove_dir_all(&staged_app);
    }

    let copy_res = run_checked(
        "/usr/bin/ditto",
        &[mounted_app.as_os_str(), staged_app.as_os_str()],
        "ditto",
    );
    temp.detach();
    if let Err(err) = copy_res {
        let _ = fs::remove_dir_all(&staged_app);
        return Err(err);
    }

    let _ = Command::new("/usr/bin/xattr")
        .args(["-cr"])
        .arg(&staged_app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    if let Err(err) = run_checked(
        "/usr/bin/codesign",
        &[
            OsStr::new("--verify"),
            OsStr::new("--deep"),
            OsStr::new("--strict"),
            staged_app.as_os_str(),
        ],
        "codesign verify",
    ) {
        let _ = fs::remove_dir_all(&staged_app);
        return Err(err);
    }

    let backup_app = parent_dir.join(format!(".Aera.app.backup-{pid}"));
    if backup_app.exists() {
        let _ = fs::remove_dir_all(&backup_app);
    }
    let had_existing = target_app.exists();
    if had_existing && let Err(err) = fs::rename(target_app, &backup_app) {
        let _ = fs::remove_dir_all(&staged_app);
        return Err(format!(
            "cannot replace {} (check directory permissions): {err}",
            target_app.display()
        ));
    }

    if let Err(err) = fs::rename(&staged_app, target_app) {
        if had_existing {
            let _ = fs::rename(&backup_app, target_app);
        }
        let _ = fs::remove_dir_all(&staged_app);
        return Err(format!(
            "failed to activate updated bundle at {}: {err}",
            target_app.display()
        ));
    }

    if had_existing {
        let _ = fs::remove_dir_all(&backup_app);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn is_transient_windows_lock_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(target_os = "windows")]
fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    // Windows Defender real-time scanning and cloud sync (e.g. OneDrive) briefly lock newly
    // written executables; retry transient sharing/access errors before failing.
    const RETRY_DELAYS_MS: &[u64] = &[50, 100, 150, 200, 250, 300, 400, 500];
    let mut last_err = match fs::rename(from, to) {
        Ok(()) => return Ok(()),
        Err(err) if is_transient_windows_lock_error(&err) => err,
        Err(err) => return Err(err),
    };
    for &delay_ms in RETRY_DELAYS_MS {
        std::thread::sleep(Duration::from_millis(delay_ms));
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if is_transient_windows_lock_error(&err) => last_err = err,
            Err(err) => return Err(err),
        }
    }
    Err(last_err)
}

#[cfg(target_os = "windows")]
fn install_dmg_bytes_blocking(
    zip_bytes: &[u8],
    _archive_name: &str,
    target_exe: &Path,
) -> Result<(), String> {
    use std::io::Read as _;

    let Some(parent_dir) = target_exe.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err(format!("invalid install path: {}", target_exe.display()));
    };
    if !parent_dir.is_dir() {
        fs::create_dir_all(parent_dir).map_err(|err| {
            format!(
                "cannot create target directory {}: {err}",
                parent_dir.display()
            )
        })?;
    }

    let cursor = std::io::Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|err| format!("downloaded Windows archive is not a valid ZIP: {err}"))?;

    let mut exe_bytes = Vec::new();
    let mut found = false;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|err| format!("failed reading ZIP entry: {err}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name();
        let file_name = name.rsplit(['/', '\\']).next().unwrap_or(name);
        if file_name.eq_ignore_ascii_case("aera.exe") {
            let expected_cap = usize::try_from(entry.size())
                .unwrap_or(0)
                .min(MAX_DMG_BYTES);
            exe_bytes.reserve_exact(expected_cap);
            let mut limited = entry.by_ref().take((MAX_DMG_BYTES + 1) as u64);
            limited
                .read_to_end(&mut exe_bytes)
                .map_err(|err| format!("failed extracting aera.exe: {err}"))?;
            if exe_bytes.len() > MAX_DMG_BYTES {
                return Err("extracted aera.exe exceeds size limit".to_string());
            }
            found = true;
            break;
        }
    }
    if !found || exe_bytes.is_empty() {
        return Err("downloaded ZIP does not contain aera.exe".to_string());
    }

    let pid = std::process::id();
    let staged_exe = windows_staged_path(parent_dir, target_exe, pid);
    if staged_exe.exists() {
        let _ = fs::remove_file(&staged_exe);
    }
    fs::write(&staged_exe, &exe_bytes).map_err(|err| {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            format!(
                "cannot write update into {} (folder is read-only or requires administrator privileges — move aera.exe to a user-writable folder such as %LOCALAPPDATA%\\Aera): {err}",
                parent_dir.display()
            )
        } else {
            format!("failed writing staged executable: {err}")
        }
    })?;

    // Best-effort sweep of older backups; use a PID-unique backup name so a locked legacy
    // `aera.exe.old` from another instance or antivirus scan cannot block the swap.
    let backup_exe = windows_backup_path(parent_dir, target_exe, pid);
    if backup_exe.exists() {
        let _ = fs::remove_file(&backup_exe);
    }

    let had_existing = target_exe.exists();
    if had_existing && let Err(err) = rename_with_retry(target_exe, &backup_exe) {
        let _ = fs::remove_file(&staged_exe);
        return Err(format!(
            "cannot replace {} (check directory permissions or antivirus lock): {err}",
            target_exe.display()
        ));
    }

    if let Err(err) = rename_with_retry(&staged_exe, target_exe) {
        if had_existing {
            let _ = rename_with_retry(&backup_exe, target_exe);
        }
        let _ = fs::remove_file(&staged_exe);
        return Err(format!(
            "failed to activate updated executable at {}: {err}",
            target_exe.display()
        ));
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn install_dmg_bytes_blocking(bytes: &[u8], _name: &str, target_exe: &Path) -> Result<(), String> {
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;

    let parent_dir = target_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "cannot determine install directory for target executable".to_string())?;
    fs::create_dir_all(parent_dir)
        .map_err(|err| format!("failed creating install directory: {err}"))?;

    let decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|err| format!("downloaded file is not a valid tar.gz archive: {err}"))?;

    let mut exe_bytes = Vec::new();
    let mut found = false;
    for entry_result in entries {
        let mut entry =
            entry_result.map_err(|err| format!("failed reading tar.gz entry: {err}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|err| format!("failed reading tar.gz entry path: {err}"))?;
        if path.file_name() == Some(OsStr::new("aera")) {
            let mut limited = entry.by_ref().take((MAX_DMG_BYTES + 1) as u64);
            limited
                .read_to_end(&mut exe_bytes)
                .map_err(|err| format!("failed extracting aera binary: {err}"))?;
            if exe_bytes.len() > MAX_DMG_BYTES {
                return Err("extracted aera binary exceeds size limit".to_string());
            }
            found = true;
            break;
        }
    }
    if !found || exe_bytes.is_empty() {
        return Err("downloaded tar.gz does not contain an aera binary".to_string());
    }

    let pid = std::process::id();
    let staged_exe = parent_dir.join(format!(".aera.staged-{pid}"));
    if staged_exe.exists() {
        let _ = fs::remove_file(&staged_exe);
    }
    fs::write(&staged_exe, &exe_bytes)
        .map_err(|err| format!("failed writing staged executable: {err}"))?;

    if let Err(err) = fs::set_permissions(&staged_exe, fs::Permissions::from_mode(0o755)) {
        let _ = fs::remove_file(&staged_exe);
        return Err(format!(
            "failed marking staged executable as executable: {err}"
        ));
    }

    if let Err(err) = fs::rename(&staged_exe, target_exe) {
        let _ = fs::remove_file(&staged_exe);
        return Err(format!(
            "cannot replace {} (check directory permissions): {err}",
            target_exe.display()
        ));
    }

    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn install_dmg_bytes_blocking(
    _bytes: &[u8],
    _name: &str,
    _target_app: &Path,
) -> Result<(), String> {
    Err("in-app update installation is not supported on this platform".to_string())
}

/// Fetches and parses the expected SHA-256 digest for the current architecture's DMG.
///
/// # Errors
///
/// Returns an error if the release lacks a DMG or `SHA256SUMS.txt` asset, downloading fails, or no matching checksum is found.
pub async fn fetch_expected_sha256(
    http_client: Arc<dyn HttpClient>,
    update: &AvailableUpdate,
    cached_token: &mut Option<String>,
    background: &gpui::BackgroundExecutor,
) -> Result<[u8; 32], UpdateError> {
    let dmg_asset = update.dmg_asset.as_ref().ok_or_else(|| {
        UpdateError::Message(format!(
            "release v{} has no installer for this platform/architecture",
            update.version
        ))
    })?;
    let checksums_asset = update.checksums_asset.as_ref().ok_or_else(|| {
        UpdateError::Message(format!(
            "release v{} is missing SHA256SUMS.txt",
            update.version
        ))
    })?;

    let checksums_bytes = download_asset_bytes(
        http_client,
        checksums_asset,
        cached_token,
        MAX_CHECKSUMS_BYTES,
        background,
        false,
        None,
    )
    .await?;
    let checksums_text = std::str::from_utf8(&checksums_bytes)
        .map_err(|_| UpdateError::Message("SHA256SUMS.txt is not valid UTF-8".to_string()))?;
    parse_sha256_for_asset(checksums_text, dmg_asset.name.as_ref()).ok_or_else(|| {
        UpdateError::Message(format!(
            "SHA256SUMS.txt has no entry for {}",
            dmg_asset.name
        ))
    })
}

/// Downloads the release DMG bytes (bounded by [`MAX_DMG_BYTES`]), invoking `on_progress` as chunks stream in.
///
/// # Errors
///
/// Returns an error if no matching macOS DMG asset exists, the download fails, or the payload exceeds the size limit.
pub async fn download_dmg_bytes_with_progress(
    http_client: Arc<dyn HttpClient>,
    update: &AvailableUpdate,
    cached_token: &mut Option<String>,
    background: &gpui::BackgroundExecutor,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(String, Vec<u8>), UpdateError> {
    let dmg_asset = update.dmg_asset.as_ref().ok_or_else(|| {
        UpdateError::Message(format!(
            "release v{} has no installer for this platform/architecture",
            update.version
        ))
    })?;
    let bytes = download_asset_bytes(
        http_client,
        dmg_asset,
        cached_token,
        MAX_DMG_BYTES,
        background,
        false,
        Some(on_progress),
    )
    .await?;
    Ok((dmg_asset.name.to_string(), bytes))
}

/// Verifies SHA-256 and atomically installs `Aera.app` into [`resolve_install_target`].
///
/// # Errors
///
/// Returns an error if the SHA-256 digest mismatches, mounting/copying/code-signature verification fails, or replacing the bundle fails.
pub async fn verify_and_install_dmg(
    dmg_name: String,
    dmg_bytes: Vec<u8>,
    expected_hash: [u8; 32],
    background: &gpui::BackgroundExecutor,
) -> Result<PathBuf, UpdateError> {
    let target_app = resolve_install_target();
    let install_target = target_app.clone();
    background
        .spawn(async move {
            if !verify_sha256(&dmg_bytes, &expected_hash) {
                return Err("SHA-256 checksum mismatch for downloaded update".to_string());
            }
            install_dmg_bytes_blocking(&dmg_bytes, &dmg_name, &install_target)
        })
        .await
        .map_err(UpdateError::Message)?;
    Ok(target_app)
}

#[cfg(target_os = "windows")]
fn resolve_windows_powershell() -> PathBuf {
    if let Some(sys_root) = std::env::var_os("SystemRoot").filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(sys_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("powershell.exe")
}

/// Spawns a detached helper that waits for the current PID to exit and launches `target_app`.
///
/// # Errors
///
/// Returns an error if the platform relaunch helper fails to spawn.
pub fn spawn_relaunch_helper(target_app: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        Command::new("/bin/sh")
            .args([
                OsStr::new("-c"),
                OsStr::new(
                    r#"pid="$1"; app="$2"; while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done; open "$app""#,
                ),
                OsStr::new("aera-relaunch"),
                OsStr::new(&pid),
                target_app.as_os_str(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to schedule relaunch: {err}"))
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

        let pid = std::process::id();
        let target_exe = strip_windows_verbatim_prefix(target_app);
        let work_dir = target_exe
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf);
        let backup_exe = work_dir
            .as_deref()
            .map(|dir| windows_backup_path(dir, &target_exe, pid))
            .unwrap_or_default();
        let legacy_backup = work_dir
            .as_deref()
            .map(|dir| dir.join("aera.exe.old"))
            .unwrap_or_default();

        // Pass paths via environment variables (cleared before launching the updated app)
        // and hide the console via CREATE_NO_WINDOW instead of `-WindowStyle Hidden`.
        let script = r#"
$pidToWaitFor = [int]$env:AERA_RELAUNCH_PID
$exePath = $env:AERA_RELAUNCH_EXE
$backupPath = $env:AERA_RELAUNCH_BACKUP
$legacyBackupPath = $env:AERA_RELAUNCH_LEGACY_BACKUP
$workDir = $env:AERA_RELAUNCH_WORKDIR

[Environment]::SetEnvironmentVariable("AERA_RELAUNCH_PID", $null)
[Environment]::SetEnvironmentVariable("AERA_RELAUNCH_EXE", $null)
[Environment]::SetEnvironmentVariable("AERA_RELAUNCH_BACKUP", $null)
[Environment]::SetEnvironmentVariable("AERA_RELAUNCH_LEGACY_BACKUP", $null)
[Environment]::SetEnvironmentVariable("AERA_RELAUNCH_WORKDIR", $null)

for ($i = 0; $i -lt 300; $i++) {
    if (-not (Get-Process -Id $pidToWaitFor -ErrorAction SilentlyContinue)) {
        break
    }
    Start-Sleep -Milliseconds 100
}

foreach ($oldPath in @($backupPath, $legacyBackupPath)) {
    if ([string]::IsNullOrEmpty($oldPath)) { continue }
    for ($attempt = 0; $attempt -lt 8; $attempt++) {
        if (-not (Test-Path -LiteralPath $oldPath)) { break }
        Remove-Item -LiteralPath $oldPath -Force -ErrorAction SilentlyContinue
        if (-not (Test-Path -LiteralPath $oldPath)) { break }
        Start-Sleep -Milliseconds 150
    }
}

if ([string]::IsNullOrEmpty($workDir)) {
    Start-Process -FilePath $exePath
} else {
    Start-Process -FilePath $exePath -WorkingDirectory $workDir
}
"#;

        let mut cmd = Command::new(resolve_windows_powershell());
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("AERA_RELAUNCH_PID", pid.to_string())
            .env("AERA_RELAUNCH_EXE", &target_exe)
            .env("AERA_RELAUNCH_BACKUP", &backup_exe)
            .env("AERA_RELAUNCH_LEGACY_BACKUP", &legacy_backup)
            .env(
                "AERA_RELAUNCH_WORKDIR",
                work_dir.as_deref().unwrap_or_else(|| Path::new("")),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        if cmd.spawn().is_ok() {
            return Ok(());
        }

        // Fallback to cmd.exe if PowerShell is unavailable or blocked by policy.
        let cmd_path = std::env::var_os("ComSpec")
            .filter(|v| !v.is_empty())
            .map_or_else(|| PathBuf::from("cmd.exe"), PathBuf::from);
        let mut fallback = Command::new(cmd_path);
        fallback.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        let cmd_script = if work_dir.is_some() {
            r#"ping -n 3 127.0.0.1 >NUL & del /F /Q "%AERA_RELAUNCH_BACKUP%" >NUL 2>&1 & del /F /Q "%AERA_RELAUNCH_LEGACY_BACKUP%" >NUL 2>&1 & set AERA_RELAUNCH_EXE= & set AERA_RELAUNCH_BACKUP= & set AERA_RELAUNCH_LEGACY_BACKUP= & set AERA_RELAUNCH_WORKDIR= & start "" /D "%AERA_RELAUNCH_WORKDIR%" "%AERA_RELAUNCH_EXE%""#
        } else {
            r#"ping -n 3 127.0.0.1 >NUL & del /F /Q "%AERA_RELAUNCH_BACKUP%" >NUL 2>&1 & del /F /Q "%AERA_RELAUNCH_LEGACY_BACKUP%" >NUL 2>&1 & set AERA_RELAUNCH_EXE= & set AERA_RELAUNCH_BACKUP= & set AERA_RELAUNCH_LEGACY_BACKUP= & set AERA_RELAUNCH_WORKDIR= & start "" "%AERA_RELAUNCH_EXE%""#
        };
        fallback
            .args(["/D", "/C", cmd_script])
            .env("AERA_RELAUNCH_EXE", &target_exe)
            .env("AERA_RELAUNCH_BACKUP", &backup_exe)
            .env("AERA_RELAUNCH_LEGACY_BACKUP", &legacy_backup)
            .env(
                "AERA_RELAUNCH_WORKDIR",
                work_dir.as_deref().unwrap_or_else(|| Path::new("")),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to schedule relaunch: {err}"))
    }

    #[cfg(target_os = "linux")]
    {
        let pid = std::process::id().to_string();
        Command::new("/bin/sh")
            .args([
                OsStr::new("-c"),
                OsStr::new(
                    r#"pid="$1"; bin="$2"; while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done; exec "$bin""#,
                ),
                OsStr::new("aera-relaunch"),
                OsStr::new(&pid),
                target_app.as_os_str(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to schedule relaunch: {err}"))
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = target_app;
        Err("relaunch helper is not supported on this platform".to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;

    use super::*;
    use crate::http_client::AeraHttpClient;

    #[test]
    fn semver_parses_and_orders_without_allocations() {
        assert_eq!(
            SemVer::parse("v0.2.10"),
            Some(SemVer {
                major: 0,
                minor: 2,
                patch: 10
            })
        );
        assert_eq!(
            SemVer::parse("1.4"),
            Some(SemVer {
                major: 1,
                minor: 4,
                patch: 0
            })
        );
        assert_eq!(
            SemVer::parse("0.3.0-rc.1+build.5"),
            Some(SemVer {
                major: 0,
                minor: 3,
                patch: 0
            })
        );
        assert!(SemVer::parse("0.2.0") > SemVer::parse("0.1.9"));
        assert!(SemVer::parse("1.0.0") > SemVer::parse("0.99.99"));
        assert!(SemVer::parse("not-a-version").is_none());
        assert!(SemVer::parse("1.2.3.4").is_none());
    }

    #[test]
    fn parse_latest_release_accepts_newer_stable_release_and_assets() {
        let arch_dmg = format!("Aera-0.2.0{}", target_dmg_suffix());
        let json = format!(
            r#"{{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/vipmax/aera/releases/tag/v0.2.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {{
                    "name": "{arch_dmg}",
                    "url": "https://api.github.com/repos/vipmax/aera/releases/assets/101",
                    "browser_download_url": "https://github.com/vipmax/aera/releases/download/v0.2.0/{arch_dmg}",
                    "size": 10485760
                }},
                {{
                    "name": "SHA256SUMS.txt",
                    "url": "https://api.github.com/repos/vipmax/aera/releases/assets/102",
                    "browser_download_url": "https://github.com/vipmax/aera/releases/download/v0.2.0/SHA256SUMS.txt",
                    "size": 96
                }}
            ]
        }}"#
        );
        let update = parse_latest_release("0.1.0", json.as_bytes()).expect("newer release");
        assert_eq!(update.version.as_ref(), "0.2.0");
        assert_eq!(
            update.url.as_ref(),
            "https://github.com/vipmax/aera/releases/tag/v0.2.0"
        );
        assert_eq!(
            update.dmg_asset.as_ref().map(|a| a.name.as_ref()),
            Some(arch_dmg.as_str())
        );
        assert_eq!(
            update.dmg_asset.as_ref().and_then(|a| a.size),
            Some(10_485_760)
        );
        assert_eq!(
            update.checksums_asset.as_ref().map(|a| a.name.as_ref()),
            Some("SHA256SUMS.txt")
        );
    }

    #[test]
    fn parse_latest_release_accepts_lowercase_aera_dmg_and_ignores_remote_prefix() {
        let arch_dmg = format!("aera-0.2.0{}", target_dmg_suffix());
        let remote_dmg = format!("aera-remote-0.2.0{}", target_dmg_suffix());
        let json = format!(
            r#"{{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/vipmax/aera/releases/tag/v0.2.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {{
                    "name": "{remote_dmg}",
                    "url": "https://api.github.com/repos/vipmax/aera/releases/assets/100",
                    "browser_download_url": "https://github.com/vipmax/aera/releases/download/v0.2.0/{remote_dmg}",
                    "size": 1024
                }},
                {{
                    "name": "{arch_dmg}",
                    "url": "https://api.github.com/repos/vipmax/aera/releases/assets/101",
                    "browser_download_url": "https://github.com/vipmax/aera/releases/download/v0.2.0/{arch_dmg}",
                    "size": 10485760
                }}
            ]
        }}"#
        );
        let update = parse_latest_release("0.1.0", json.as_bytes()).expect("newer release");
        assert_eq!(
            update.dmg_asset.as_ref().map(|a| a.name.as_ref()),
            Some(arch_dmg.as_str())
        );
    }

    #[test]
    fn parse_latest_release_ignores_equal_older_draft_prerelease_and_foreign_url() {
        let equal = br#"{
            "tag_name": "v0.1.0",
            "html_url": "https://github.com/vipmax/aera/releases/tag/v0.1.0",
            "draft": false,
            "prerelease": false
        }"#;
        assert!(parse_latest_release("0.1.0", equal).is_none());

        let prerelease = br#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/vipmax/aera/releases/tag/v0.2.0",
            "draft": false,
            "prerelease": true
        }"#;
        assert!(parse_latest_release("0.1.0", prerelease).is_none());

        let draft = br#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/vipmax/aera/releases/tag/v0.2.0",
            "draft": true,
            "prerelease": false
        }"#;
        assert!(parse_latest_release("0.1.0", draft).is_none());

        let foreign = br#"{
            "tag_name": "v0.2.0",
            "html_url": "https://evil.example.com/v0.2.0",
            "draft": false,
            "prerelease": false
        }"#;
        assert!(parse_latest_release("0.1.0", foreign).is_none());
    }

    #[test]
    fn parse_sha256_and_verify_match_exact_asset_and_reject_tamper() {
        use std::fmt::Write as _;
        let payload = b"aera-dmg-bytes";
        let expected: [u8; 32] = Sha256::digest(payload).into();
        let mut hex = String::with_capacity(64);
        for b in expected {
            let _ = write!(hex, "{b:02x}");
        }
        let sums = format!(
            "0000000000000000000000000000000000000000000000000000000000000000  Aera-0.0.2-macos-x86_64.dmg\n{hex}  Aera-0.0.2-macos-arm64.dmg\n"
        );
        let parsed =
            parse_sha256_for_asset(&sums, "Aera-0.0.2-macos-arm64.dmg").expect("parsed sha256");
        assert_eq!(parsed, expected);
        assert!(verify_sha256(payload, &parsed));
        assert!(!verify_sha256(b"tampered", &parsed));
        assert!(parse_sha256_for_asset(&sums, "Aera-0.0.2-other.dmg").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn resolve_install_target_handles_app_bundle_volumes_and_dev_binary() {
        assert_eq!(
            resolve_install_target_from(Some(Path::new(
                "/Applications/Aera.app/Contents/MacOS/aera"
            ))),
            PathBuf::from("/Applications/Aera.app")
        );
        assert_eq!(
            resolve_install_target_from(Some(Path::new(
                "/Users/max/Applications/Aera.app/Contents/MacOS/aera"
            ))),
            PathBuf::from("/Users/max/Applications/Aera.app")
        );
        assert_eq!(
            resolve_install_target_from(Some(Path::new(
                "/Volumes/Aera/Aera.app/Contents/MacOS/aera"
            ))),
            PathBuf::from("/Applications/Aera.app")
        );
        assert_eq!(
            resolve_install_target_from(Some(Path::new("/Users/max/dev/target/profiling/aera"))),
            PathBuf::from("/Applications/Aera.app")
        );
    }

    #[test]
    fn strip_windows_verbatim_prefix_normalizes_drive_and_unc_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\C:\Users\max\Aera\aera.exe")),
            PathBuf::from(r"C:\Users\max\Aera\aera.exe")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\UNC\server\share\aera.exe")),
            PathBuf::from(r"\\server\share\aera.exe")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"C:\Users\max\Aera\aera.exe")),
            PathBuf::from(r"C:\Users\max\Aera\aera.exe")
        );
    }

    #[test]
    fn cleanup_stale_windows_update_artifacts_removes_old_and_staged_files_only() {
        let dir =
            std::env::temp_dir().join(format!("aera-win-cleanup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let target = dir.join("aera.exe");
        let pid_old = windows_backup_path(&dir, &target, 1234);
        let staged = windows_staged_path(&dir, &target, 5678);
        fs::write(&target, b"active").expect("write active");
        fs::write(dir.join("aera.exe.old"), b"legacy-old").expect("write legacy old");
        fs::write(&pid_old, b"pid-old").expect("write pid old");
        fs::write(&staged, b"staged").expect("write staged");
        fs::write(dir.join("keep-me.txt"), b"keep").expect("write unrelated");

        cleanup_stale_windows_update_artifacts_in(&target);

        assert!(target.is_file(), "active exe must remain");
        assert!(
            dir.join("keep-me.txt").is_file(),
            "unrelated file must remain"
        );
        assert!(
            !dir.join("aera.exe.old").exists(),
            "legacy .old should be removed"
        );
        assert!(!pid_old.exists(), "pid .old should be removed");
        assert!(!staged.exists(), "staged file should be removed");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn resolve_install_target_returns_current_windows_executable() {
        assert_eq!(
            resolve_install_target_from(Some(Path::new(r"C:\Users\max\Aera\aera.exe"))),
            PathBuf::from(r"C:\Users\max\Aera\aera.exe")
        );
        assert_eq!(
            resolve_install_target_from(Some(Path::new(r"\\?\C:\Users\max\Aera\aera.exe"))),
            PathBuf::from(r"C:\Users\max\Aera\aera.exe")
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_zip_installer_replaces_binary_handles_nested_case_and_preserves_on_error() {
        use std::io::Write as _;

        let build_zip = |entry_name: &str, payload: &[u8]| -> Vec<u8> {
            let mut cursor = std::io::Cursor::new(Vec::new());
            {
                let mut writer = zip::ZipWriter::new(&mut cursor);
                let opts = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                writer.start_file(entry_name, opts).expect("start file");
                writer.write_all(payload).expect("write zip payload");
                writer.finish().expect("finish zip");
            }
            cursor.into_inner()
        };

        let dir = std::env::temp_dir().join(format!("aera-win-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let target = dir.join("aera.exe");
        fs::write(&target, b"old-binary-v1").expect("write v1");

        // Corrupt ZIP must fail without modifying existing executable.
        let err = install_dmg_bytes_blocking(b"not-a-zip", "bad.zip", &target)
            .expect_err("corrupt zip should fail");
        assert!(err.contains("not a valid ZIP"), "unexpected error: {err}");
        assert_eq!(fs::read(&target).expect("read v1"), b"old-binary-v1");

        // Valid ZIP missing `aera.exe` must fail without modifying existing executable.
        let missing_zip = build_zip("README.txt", b"hello");
        let err = install_dmg_bytes_blocking(&missing_zip, "missing.zip", &target)
            .expect_err("zip without aera.exe should fail");
        assert!(
            err.contains("does not contain aera.exe"),
            "unexpected error: {err}"
        );
        assert_eq!(fs::read(&target).expect("read v1"), b"old-binary-v1");

        // Valid ZIP with nested uppercase `dist/Aera.EXE` replaces target and backs up v1.
        let valid_zip = build_zip("dist/Aera.EXE", b"new-binary-v2");
        install_dmg_bytes_blocking(&valid_zip, "Aera-0.0.5-windows-x86_64.zip", &target)
            .expect("install v2");
        assert_eq!(fs::read(&target).expect("read v2"), b"new-binary-v2");
        let backup_path = windows_backup_path(&dir, &target, std::process::id());
        assert_eq!(
            fs::read(&backup_path).expect("read backup"),
            b"old-binary-v1"
        );
        let staged_leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("read_dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".staged-"))
            .collect();
        assert!(
            staged_leftovers.is_empty(),
            "staged files must not leak: {staged_leftovers:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resolve_install_target_returns_current_linux_executable() {
        assert_eq!(
            resolve_install_target_from(Some(Path::new("/home/max/.local/bin/aera"))),
            PathBuf::from("/home/max/.local/bin/aera")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_tar_gz_installer_replaces_binary_sets_executable_bit_and_preserves_on_error() {
        use std::os::unix::fs::PermissionsExt as _;

        let build_tar_gz = |entry_path: &str, payload: &[u8]| -> Vec<u8> {
            let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, entry_path, payload)
                .expect("append tar entry");
            let encoder = builder.into_inner().expect("finish tar");
            encoder.finish().expect("finish gzip")
        };

        let dir =
            std::env::temp_dir().join(format!("aera-linux-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let target = dir.join("aera");
        fs::write(&target, b"old-binary-v1").expect("write v1");

        // Corrupt gzip must fail without modifying existing executable.
        let err = install_dmg_bytes_blocking(b"not-a-tar-gz", "bad.tar.gz", &target)
            .expect_err("corrupt tar.gz should fail");
        assert!(
            err.contains("tar.gz") || err.contains("valid"),
            "unexpected error: {err}"
        );
        assert_eq!(fs::read(&target).expect("read v1"), b"old-binary-v1");

        // Valid tar.gz without `aera` binary must fail without modifying existing executable.
        let missing_tar = build_tar_gz("aera-0.0.6/README.md", b"hello");
        let err = install_dmg_bytes_blocking(&missing_tar, "missing.tar.gz", &target)
            .expect_err("tar.gz without aera should fail");
        assert!(
            err.contains("does not contain an aera binary"),
            "unexpected error: {err}"
        );
        assert_eq!(fs::read(&target).expect("read v1"), b"old-binary-v1");

        // Valid tar.gz with nested `aera-0.0.6/aera` replaces target and marks it executable.
        let valid_tar = build_tar_gz("aera-0.0.6/aera", b"new-binary-v2");
        install_dmg_bytes_blocking(&valid_tar, "Aera-0.0.6-linux-x86_64.tar.gz", &target)
            .expect("install v2");
        assert_eq!(fs::read(&target).expect("read v2"), b"new-binary-v2");
        let mode = fs::metadata(&target)
            .expect("stat target")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755, "updated binary should be executable (0755)");
        let staged_leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("read_dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".staged-"))
            .collect();
        assert!(
            staged_leftovers.is_empty(),
            "staged files must not leak: {staged_leftovers:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn check_for_update_at_fetches_and_parses_local_endpoint(_cx: &mut gpui::TestAppContext) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let addr = listener.local_addr().expect("local addr");

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(&mut stream);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read line");
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            drop(reader);
            let payload = br#"{"tag_name":"v0.2.0","html_url":"https://github.com/vipmax/aera/releases/tag/v0.2.0","draft":false,"prerelease":false}"#;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            stream.write_all(header.as_bytes()).expect("write header");
            stream.write_all(payload).expect("write payload");
        });

        let client: Arc<dyn HttpClient> = Arc::new(AeraHttpClient::new());
        let url = format!("http://{addr}/releases/latest");
        let result =
            futures::executor::block_on(check_for_update_at(client, &url, "0.1.0", None, true))
                .expect("update checked");
        let UpdateCheckResult::UpdateAvailable(update) = result else {
            panic!("expected UpdateAvailable");
        };
        assert_eq!(update.version.as_ref(), "0.2.0");
        assert_eq!(
            update.url.as_ref(),
            "https://github.com/vipmax/aera/releases/tag/v0.2.0"
        );
        server.join().expect("server thread");
    }

    #[gpui::test]
    fn download_bytes_authenticated_strips_auth_across_redirect_and_reports_progress(
        _cx: &mut gpui::TestAppContext,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        let redirect_url = format!("http://{addr}/cdn/asset.bin");
        let (first_chunk_seen_tx, first_chunk_seen_rx) = std::sync::mpsc::channel::<()>();

        let server = std::thread::spawn(move || {
            {
                let (mut stream, _) = listener.accept().expect("accept api");
                let mut reader = BufReader::new(&mut stream);
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("read line");
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    headers.push(line);
                }
                assert!(headers.iter().any(|h| {
                    h.to_ascii_lowercase()
                        .starts_with("authorization: bearer secret-tok")
                }));
                drop(reader);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {redirect_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(resp.as_bytes()).expect("write 302");
            }
            {
                let (mut stream, _) = listener.accept().expect("accept cdn");
                let mut reader = BufReader::new(&mut stream);
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("read line");
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    headers.push(line);
                }
                assert!(
                    !headers
                        .iter()
                        .any(|h| h.to_ascii_lowercase().starts_with("authorization:")),
                    "Authorization leaked on redirect: {headers:?}"
                );
                drop(reader);
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n")
                    .expect("write 200 headers");
                stream.write_all(b"DMG!").expect("write chunk 1");
                stream.flush().expect("flush chunk 1");
                first_chunk_seen_rx.recv().expect("wait for progress");
                stream.write_all(b"PART").expect("write chunk 2");
                stream.flush().expect("flush chunk 2");
            }
        });

        let client: Arc<dyn HttpClient> = Arc::new(AeraHttpClient::new());
        let api_url = format!("http://{addr}/repos/vipmax/aera/releases/assets/1");
        let mut events: Vec<(u64, Option<u64>)> = Vec::new();
        let mut first_tx = Some(first_chunk_seen_tx);
        let mut on_progress = |downloaded: u64, total: Option<u64>| {
            events.push((downloaded, total));
            if downloaded == 4
                && let Some(tx) = first_tx.take()
            {
                let _ = tx.send(());
            }
        };
        let bytes = futures::executor::block_on(download_bytes_authenticated(
            client,
            &api_url,
            "secret-tok",
            1024,
            None,
            true,
            Some(&mut on_progress),
        ))
        .expect("downloaded via redirect");
        assert_eq!(bytes, b"DMG!PART");
        assert_eq!(events, vec![(0, Some(8)), (4, Some(8)), (8, Some(8))]);
        server.join().expect("server thread");
    }
}
