//! Lightweight background update check against GitHub Releases.

use std::sync::Arc;
use std::time::Duration;

use futures::AsyncReadExt as _;
use gpui::SharedString;
use gpui::http_client::{AsyncBody, HttpClient, RequestTimeout, http};
use serde::Deserialize;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_LATEST_RELEASE_URL: &str = "https://api.github.com/repos/vipmax/aera/releases/latest";
const ALLOWED_RELEASE_URL_PREFIX: &str = "https://github.com/vipmax/aera/";
const UPDATE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RELEASE_JSON_BYTES: usize = 256 * 1024;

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
pub struct AvailableUpdate {
    pub version: SharedString,
    pub url: SharedString,
}

#[derive(Deserialize)]
struct GitHubLatestRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// Parses GitHub's `/releases/latest` JSON payload and returns an update only if it is
/// a stable release strictly newer than `current_version`.
pub fn parse_latest_release(current_version: &str, body: &[u8]) -> Option<AvailableUpdate> {
    let current = SemVer::parse(current_version)?;
    let release: GitHubLatestRelease = serde_json::from_slice(body).ok()?;
    if release.draft || release.prerelease {
        return None;
    }
    let latest = SemVer::parse(&release.tag_name)?;
    if latest <= current {
        return None;
    }
    if !release.html_url.starts_with(ALLOWED_RELEASE_URL_PREFIX) {
        return None;
    }
    Some(AvailableUpdate {
        version: format!("{}.{}.{}", latest.major, latest.minor, latest.patch).into(),
        url: release.html_url.into(),
    })
}

/// Performs a bounded, non-blocking check for a newer GitHub Release.
/// Network, timeout, or non-200 responses silently yield `None`.
pub async fn check_for_update(
    http_client: Arc<dyn HttpClient>,
    current_version: &str,
) -> Option<AvailableUpdate> {
    check_for_update_at(http_client, GITHUB_LATEST_RELEASE_URL, current_version).await
}

async fn check_for_update_at(
    http_client: Arc<dyn HttpClient>,
    url: &str,
    current_version: &str,
) -> Option<AvailableUpdate> {
    let request = http::Request::builder()
        .method("GET")
        .uri(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .extension(RequestTimeout(UPDATE_REQUEST_TIMEOUT))
        .body(AsyncBody::empty())
        .ok()?;

    let mut response = http_client.send(request).await.ok()?;
    if !response.status().is_success() {
        return None;
    }

    let mut body = Vec::with_capacity(4096);
    let mut limited = response
        .body_mut()
        .take((MAX_RELEASE_JSON_BYTES + 1) as u64);
    limited.read_to_end(&mut body).await.ok()?;
    if body.len() > MAX_RELEASE_JSON_BYTES {
        return None;
    }

    parse_latest_release(current_version, &body)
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
    fn parse_latest_release_accepts_newer_stable_release() {
        let json = br#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/vipmax/aera/releases/tag/v0.2.0",
            "draft": false,
            "prerelease": false,
            "body": "notes ignored"
        }"#;
        let update = parse_latest_release("0.1.0", json).expect("newer release");
        assert_eq!(update.version.as_ref(), "0.2.0");
        assert_eq!(
            update.url.as_ref(),
            "https://github.com/vipmax/aera/releases/tag/v0.2.0"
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
    fn check_for_update_at_fetches_and_parses_local_endpoint() {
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
        let update = futures::executor::block_on(check_for_update_at(client, &url, "0.1.0"))
            .expect("update detected");
        assert_eq!(update.version.as_ref(), "0.2.0");
        assert_eq!(
            update.url.as_ref(),
            "https://github.com/vipmax/aera/releases/tag/v0.2.0"
        );
        server.join().expect("server thread");
    }
}
