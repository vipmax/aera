//! Shared app-level bounded LRU image cache and persistent HTTP disk cache
//! for Markdown preview images (`http(s)` URLs, local files, and `data:` URIs).
//!
//! Images are always decoded at their full native resolution (no downscaling)
//! via GPUI's built-in decoders so static images, SVGs, and animated GIF/WebP
//! frames stay crisp and retain animation frames.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::AsyncReadExt as _;
use gpui::http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy,
    http::{self, StatusCode},
};
use gpui::{
    App, AppContext as _, Context, Entity, EntityId, Global, Image, ImageFormat, RenderImage,
    SharedString, SharedUri, SvgRenderer, Task,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// Maximum number of decoded images kept in memory across all Markdown previews.
const MAX_IN_MEMORY_IMAGES: usize = 48;
/// Soft cap on decoded BGRA8 pixel memory retained in RAM + GPU atlas (~160 MiB).
const MAX_IN_MEMORY_BYTES: usize = 160 * 1024 * 1024;
/// Maximum number of failed entries retained in memory.
const MAX_FAILED_ENTRIES: usize = 64;
/// Cooldown before retrying a failed image load automatically.
const FAILED_RETRY_COOLDOWN: Duration = Duration::from_secs(5);
/// Minimum interval between background `stat` checks for cached local images.
const LOCAL_REVALIDATE_INTERVAL: Duration = Duration::from_millis(500);
/// Hard byte cap on a single remote or `data:` image payload (32 MiB).
const MAX_REMOTE_IMAGE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum number of cached remote image payloads retained on disk.
const MAX_DISK_CACHE_FILES: usize = 256;
/// Maximum total size of cached remote image payloads on disk (128 MiB).
const MAX_DISK_CACHE_BYTES: u64 = 128 * 1024 * 1024;
/// Cap on view IDs retained per loaded entry for background-update notifications.
const MAX_SUBSCRIBED_VIEWS: usize = 16;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MarkdownImageSource {
    Remote(SharedUri),
    Local(Arc<Path>),
    DataUri(SharedString),
}

impl MarkdownImageSource {
    pub(crate) fn cache_key(&self) -> String {
        match self {
            Self::Remote(uri) => format!("url:{uri}"),
            Self::Local(path) => format!("file:{}", path.to_string_lossy()),
            Self::DataUri(uri) => format!("data:{}", sha256_hex(uri.as_bytes())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LocalFileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn read_local_file_stamp(path: &Path) -> Option<LocalFileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some(LocalFileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DiskCacheMeta {
    url: String,
    etag: Option<String>,
    last_modified: Option<String>,
    content_type: Option<String>,
    #[serde(default)]
    content_sha256: Option<String>,
    cached_at_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RemoteCacheMeta {
    etag: Option<String>,
    last_modified: Option<String>,
    content_type: Option<String>,
    content_sha256: String,
}

fn cache_control_has_no_store(header: Option<&str>) -> bool {
    header.is_some_and(|raw| {
        raw.split(',')
            .any(|part| part.trim().eq_ignore_ascii_case("no-store"))
    })
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn render_image_bytes(image: &RenderImage) -> usize {
    let mut total = 0usize;
    for frame in 0..image.frame_count() {
        let size = image.size(frame);
        let w = usize::try_from(size.width.0).unwrap_or(0);
        let h = usize::try_from(size.height.0).unwrap_or(0);
        total = total.saturating_add(w.saturating_mul(h).saturating_mul(4));
    }
    total
}

fn disk_cache_paths(dir: &Path, url: &str) -> (PathBuf, PathBuf) {
    let key = sha256_hex(url.as_bytes());
    (
        dir.join(format!("{key}.bin")),
        dir.join(format!("{key}.json")),
    )
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cache");
    let tmp = target.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    fs::write(&tmp, bytes)?;
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn read_disk_cache_entry(dir: &Path, url: &str) -> Option<(Vec<u8>, DiskCacheMeta)> {
    let (bin_path, meta_path) = disk_cache_paths(dir, url);
    let meta_bytes = fs::read(&meta_path).ok()?;
    let meta: DiskCacheMeta = serde_json::from_slice(&meta_bytes).ok()?;
    if meta.url != url {
        return None;
    }
    let bytes = fs::read(&bin_path).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_REMOTE_IMAGE_BYTES {
        return None;
    }
    Some((bytes, meta))
}

fn remove_disk_cache_entry(dir: &Path, url: &str) {
    let (bin_path, meta_path) = disk_cache_paths(dir, url);
    let _ = fs::remove_file(bin_path);
    let _ = fs::remove_file(meta_path);
}

fn write_disk_cache_entry(dir: &Path, url: &str, bytes: &[u8], meta: &DiskCacheMeta) {
    let Ok(meta_json) = serde_json::to_vec(meta) else {
        return;
    };
    let (bin_path, meta_path) = disk_cache_paths(dir, url);
    if write_file_atomic(&bin_path, bytes).is_err() {
        return;
    }
    if write_file_atomic(&meta_path, &meta_json).is_err() {
        let _ = fs::remove_file(&bin_path);
        return;
    }
    prune_disk_cache_dir(dir, Some(&bin_path));
}

fn update_disk_cache_meta(dir: &Path, url: &str, meta: &DiskCacheMeta) {
    let Ok(meta_json) = serde_json::to_vec(meta) else {
        return;
    };
    let (_, meta_path) = disk_cache_paths(dir, url);
    let _ = write_file_atomic(&meta_path, &meta_json);
}

fn prune_disk_cache_dir(dir: &Path, protect_bin: Option<&Path>) {
    prune_disk_cache_dir_with_limits(dir, protect_bin, MAX_DISK_CACHE_FILES, MAX_DISK_CACHE_BYTES);
}

fn prune_disk_cache_dir_with_limits(
    dir: &Path,
    protect_bin: Option<&Path>,
    max_files: usize,
    max_bytes: u64,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total_bytes = 0u64;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("bin") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        total_bytes = total_bytes.saturating_add(len);
        files.push((path, len, modified));
    }

    if files.len() <= max_files && total_bytes <= max_bytes {
        return;
    }

    files.sort_by_key(|(_, _, modified)| *modified);
    let mut remaining_files = files.len();
    for (bin_path, len, _) in files {
        if remaining_files <= max_files && total_bytes <= max_bytes {
            break;
        }
        if protect_bin.is_some_and(|p| p == bin_path) {
            continue;
        }
        let meta_path = bin_path.with_extension("json");
        let _ = fs::remove_file(&bin_path);
        let _ = fs::remove_file(&meta_path);
        remaining_files = remaining_files.saturating_sub(1);
        total_bytes = total_bytes.saturating_sub(len);
    }
}

fn sniff_image_format(
    bytes: &[u8],
    mime_hint: Option<&str>,
    path_hint: Option<&str>,
) -> Option<ImageFormat> {
    if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormat::PNG);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(ImageFormat::JPEG);
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some(ImageFormat::GIF);
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some(ImageFormat::WEBP);
    }
    if bytes.len() >= 2 && bytes.starts_with(b"BM") {
        return Some(ImageFormat::BMP);
    }
    if bytes.len() >= 4 && (bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*")) {
        return Some(ImageFormat::TIFF);
    }
    if bytes.len() >= 4 && bytes.starts_with(b"\0\0\x01\0") {
        return Some(ImageFormat::ICO);
    }
    if looks_like_svg(bytes) {
        return Some(ImageFormat::SVG);
    }
    if bytes.len() >= 2 && bytes[0] == b'P' && (b'1'..=b'7').contains(&bytes[1]) {
        return Some(ImageFormat::PNM);
    }

    if let Some(mime) = mime_hint {
        let base_mime = mime.split(';').next().unwrap_or(mime).trim();
        if let Some(fmt) = ImageFormat::from_mime_type(base_mime) {
            return Some(fmt);
        }
    }

    if let Some(hint) = path_hint {
        let clean = hint
            .split('#')
            .next()
            .unwrap_or(hint)
            .split('?')
            .next()
            .unwrap_or(hint);
        if let Some(ext) = Path::new(clean).extension().and_then(|e| e.to_str()) {
            return match ext.to_ascii_lowercase().as_str() {
                "png" => Some(ImageFormat::PNG),
                "jpg" | "jpeg" => Some(ImageFormat::JPEG),
                "gif" => Some(ImageFormat::GIF),
                "webp" => Some(ImageFormat::WEBP),
                "bmp" => Some(ImageFormat::BMP),
                "tif" | "tiff" => Some(ImageFormat::TIFF),
                "ico" => Some(ImageFormat::ICO),
                "svg" | "svgz" => Some(ImageFormat::SVG),
                "pbm" | "pgm" | "ppm" | "pam" | "pnm" => Some(ImageFormat::PNM),
                _ => None,
            };
        }
    }

    None
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let sample_len = bytes.len().min(512);
    let Ok(head) = std::str::from_utf8(&bytes[..sample_len]) else {
        return false;
    };
    let trimmed = head.trim_start_matches('\u{feff}').trim_start();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("<svg")
        || (lower.starts_with("<?xml") && lower.contains("<svg"))
        || (lower.starts_with("<!doctype svg"))
}

fn decode_full_render_image(
    bytes: Vec<u8>,
    mime_hint: Option<&str>,
    path_hint: Option<&str>,
    svg_renderer: SvgRenderer,
) -> Result<Arc<RenderImage>, String> {
    if bytes.is_empty() {
        return Err("Empty image payload".to_string());
    }
    let format = sniff_image_format(&bytes, mime_hint, path_hint)
        .ok_or_else(|| "Unsupported image format".to_string())?;
    let image = Image::from_bytes(format, bytes);
    image
        .to_image_data(svg_renderer)
        .map_err(|err| format!("Failed to decode image: {err}"))
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }

    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut buf = [0u8; 4];
    let mut count = 0usize;
    let mut seen_pad = false;

    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            seen_pad = true;
            continue;
        }
        if seen_pad {
            return Err("Invalid base64 padding".to_string());
        }
        let v = val(b).ok_or_else(|| "Invalid base64 character".to_string())?;
        buf[count] = v;
        count += 1;
        if count == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
            out.push((buf[2] << 6) | buf[3]);
            if out.len() > MAX_REMOTE_IMAGE_BYTES {
                return Err("Data URI image exceeds size limit".to_string());
            }
            count = 0;
        }
    }

    match count {
        0 => Ok(out),
        2 => {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            Ok(out)
        }
        3 => {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
            Ok(out)
        }
        _ => Err("Truncated base64 input".to_string()),
    }
}

fn percent_decode_bytes(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn parse_data_uri(uri: &str) -> Result<(Vec<u8>, Option<String>), String> {
    let rest = uri
        .strip_prefix("data:")
        .ok_or_else(|| "Not a data URI".to_string())?;
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| "Malformed data URI".to_string())?;

    let mut is_base64 = false;
    let mut mime: Option<String> = None;
    for (idx, part) in meta.split(';').enumerate() {
        let token = part.trim();
        if idx == 0 && !token.is_empty() && token.contains('/') {
            mime = Some(token.to_string());
        } else if token.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        }
    }

    let bytes = if is_base64 {
        decode_base64(payload)?
    } else {
        let decoded = percent_decode_bytes(payload);
        if decoded.len() > MAX_REMOTE_IMAGE_BYTES {
            return Err("Data URI image exceeds size limit".to_string());
        }
        decoded
    };
    Ok((bytes, mime))
}

enum RemoteFetchOutcome {
    NotModified {
        etag: Option<String>,
        last_modified: Option<String>,
        cache_control: Option<String>,
    },
    Fetched {
        bytes: Vec<u8>,
        content_type: Option<String>,
        etag: Option<String>,
        last_modified: Option<String>,
        cache_control: Option<String>,
    },
}

async fn fetch_remote_image(
    http_client: Arc<dyn HttpClient>,
    url: &str,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Result<RemoteFetchOutcome, String> {
    let mut builder = http::Request::builder()
        .uri(url)
        .follow_redirects(RedirectPolicy::FollowAll);
    if let Some(etag) = etag {
        builder = builder.header(http::header::IF_NONE_MATCH, etag);
    }
    if let Some(lm) = last_modified {
        builder = builder.header(http::header::IF_MODIFIED_SINCE, lm);
    }
    let request = builder
        .body(AsyncBody::empty())
        .map_err(|err| format!("Invalid image URL: {err}"))?;

    let mut response = http_client
        .send(request)
        .await
        .map_err(|err| format!("Failed to fetch image: {err}"))?;

    let header_str =
        |headers: &http::HeaderMap, name: http::header::HeaderName| -> Option<String> {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };

    if response.status() == StatusCode::NOT_MODIFIED {
        let headers = response.headers();
        return Ok(RemoteFetchOutcome::NotModified {
            etag: header_str(headers, http::header::ETAG),
            last_modified: header_str(headers, http::header::LAST_MODIFIED),
            cache_control: header_str(headers, http::header::CACHE_CONTROL),
        });
    }

    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }

    let content_type = header_str(response.headers(), http::header::CONTENT_TYPE);
    let resp_etag = header_str(response.headers(), http::header::ETAG);
    let resp_last_modified = header_str(response.headers(), http::header::LAST_MODIFIED);
    let resp_cache_control = header_str(response.headers(), http::header::CACHE_CONTROL);

    let initial_cap = if let Some(len) = response
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
    {
        let len_usize = usize::try_from(len).unwrap_or(usize::MAX);
        if len_usize > MAX_REMOTE_IMAGE_BYTES {
            return Err("Image exceeds maximum allowed size".to_string());
        }
        len_usize
    } else {
        0
    };

    let mut bytes = Vec::with_capacity(initial_cap.min(2 * 1024 * 1024));
    let mut chunk = vec![0u8; 32 * 1024];
    loop {
        let n = response
            .body_mut()
            .read(&mut chunk)
            .await
            .map_err(|err| format!("Failed to read image response: {err}"))?;
        if n == 0 {
            break;
        }
        if bytes.len().saturating_add(n) > MAX_REMOTE_IMAGE_BYTES {
            return Err("Image exceeds maximum allowed size".to_string());
        }
        bytes.extend_from_slice(&chunk[..n]);
    }

    Ok(RemoteFetchOutcome::Fetched {
        bytes,
        content_type,
        etag: resp_etag,
        last_modified: resp_last_modified,
        cache_control: resp_cache_control,
    })
}

struct LoadedPayload {
    image: Arc<RenderImage>,
    local_stamp: Option<LocalFileStamp>,
    remote_meta: Option<RemoteCacheMeta>,
    revalidate_after_load: bool,
}

enum RevalidationOutcome {
    Unchanged {
        remote_meta: Option<RemoteCacheMeta>,
    },
    Replaced {
        image: Arc<RenderImage>,
        local_stamp: Option<LocalFileStamp>,
        remote_meta: Option<RemoteCacheMeta>,
    },
    Failed(String),
}

enum ImageEntryState {
    Loading {
        waiting_views: Vec<EntityId>,
        #[allow(dead_code)]
        task: Task<()>,
    },
    Loaded {
        image: Arc<RenderImage>,
        bytes: usize,
        local_stamp: Option<LocalFileStamp>,
        remote_meta: Option<RemoteCacheMeta>,
        last_checked: Instant,
        revalidating: Option<Task<()>>,
        subscribers: Vec<EntityId>,
    },
    Failed {
        error: SharedString,
        failed_at: Instant,
    },
}

struct CacheEntry {
    last_used: u64,
    state: ImageEntryState,
}

/// Shared app-level bounded LRU cache for Markdown preview images.
///
/// Retains decoded `RenderImage`s across `MarkdownPreviewView` lifecycles,
/// supports persistent on-disk HTTP caching with `Cache-Control`/`ETag`
/// revalidation, and evicts LRU entries cleanly via `cx.drop_image`.
pub struct MarkdownImageCache {
    entries: HashMap<String, CacheEntry>,
    clock: u64,
    disk_cache_dir: Option<PathBuf>,
}

impl std::fmt::Debug for MarkdownImageCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkdownImageCache")
            .field("entries", &self.entries.len())
            .field("disk_cache_dir", &self.disk_cache_dir)
            .finish_non_exhaustive()
    }
}

struct GlobalMarkdownImageCache(Entity<MarkdownImageCache>);

impl Global for GlobalMarkdownImageCache {}

/// Configures the persistent on-disk cache directory for remote Markdown preview
/// images. Pass `None` to disable disk caching (the default under tests).
pub fn set_image_disk_cache_dir(dir: Option<PathBuf>, cx: &mut App) {
    let cache = MarkdownImageCache::global(cx);
    cache.update(cx, |cache, _| {
        cache.set_disk_cache_dir(dir);
    });
}

impl MarkdownImageCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
            disk_cache_dir: None,
        }
    }

    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        if let Some(existing) = cx.try_global::<GlobalMarkdownImageCache>() {
            return existing.0.clone();
        }
        let entity = cx.new(|_| Self::new());
        cx.observe_release(&entity, |cache, cx| {
            cache.drop_all_images(cx);
        })
        .detach();
        cx.set_global(GlobalMarkdownImageCache(entity.clone()));
        entity
    }

    pub(crate) fn set_disk_cache_dir(&mut self, dir: Option<PathBuf>) {
        self.disk_cache_dir = dir;
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn drop_all_images(&mut self, cx: &mut App) {
        for (_, entry) in self.entries.drain() {
            if let ImageEntryState::Loaded { image, .. } = entry.state {
                cx.drop_image(image, None);
            }
        }
    }

    /// Starts loading `source` in the background if not already cached or in flight,
    /// and triggers stale-while-revalidate background checks for cached remote/local images.
    pub(crate) fn prefetch(&mut self, source: &MarkdownImageSource, cx: &mut Context<Self>) {
        enum Action {
            None,
            SpawnLoad,
            RevalidateLocal(Arc<Path>, Option<LocalFileStamp>),
            RevalidateRemote(SharedUri, RemoteCacheMeta),
        }

        let key = source.cache_key();
        let tick = self.tick();

        let action = match self.entries.get_mut(&key) {
            Some(entry) => {
                entry.last_used = tick;
                match &mut entry.state {
                    ImageEntryState::Loading { .. } => Action::None,
                    ImageEntryState::Loaded {
                        local_stamp,
                        remote_meta,
                        last_checked,
                        revalidating,
                        ..
                    } => match source {
                        MarkdownImageSource::Local(path)
                            if revalidating.is_none()
                                && last_checked.elapsed() >= LOCAL_REVALIDATE_INTERVAL =>
                        {
                            *last_checked = Instant::now();
                            Action::RevalidateLocal(Arc::clone(path), *local_stamp)
                        }
                        MarkdownImageSource::Remote(url)
                            if revalidating.is_none()
                                && let Some(meta) = remote_meta.clone() =>
                        {
                            *last_checked = Instant::now();
                            Action::RevalidateRemote(url.clone(), meta)
                        }
                        _ => Action::None,
                    },
                    ImageEntryState::Failed { failed_at, .. } => {
                        if failed_at.elapsed() >= FAILED_RETRY_COOLDOWN {
                            Action::SpawnLoad
                        } else {
                            Action::None
                        }
                    }
                }
            }
            None => Action::SpawnLoad,
        };

        match action {
            Action::None => {}
            Action::SpawnLoad => self.spawn_load(key, source.clone(), None, cx),
            Action::RevalidateLocal(path, stamp) => {
                self.spawn_local_revalidation(&key, path, stamp, None, cx);
            }
            Action::RevalidateRemote(url, meta) => {
                self.spawn_remote_revalidation(&key, url, meta, cx);
            }
        }
    }

    /// Returns the cached decoded image if ready, or subscribes `view_id` to be
    /// notified as soon as background loading completes.
    pub(crate) fn load_for_view(
        &mut self,
        source: &MarkdownImageSource,
        view_id: EntityId,
        cx: &mut Context<Self>,
    ) -> Option<Result<Arc<RenderImage>, SharedString>> {
        let key = source.cache_key();
        let tick = self.tick();

        let mut revalidate_local: Option<(Arc<Path>, Option<LocalFileStamp>)> = None;
        let mut need_spawn = false;
        let mut immediate: Option<Result<Arc<RenderImage>, SharedString>> = None;

        match self.entries.get_mut(&key) {
            Some(entry) => {
                entry.last_used = tick;
                match &mut entry.state {
                    ImageEntryState::Loaded {
                        image,
                        local_stamp,
                        last_checked,
                        revalidating,
                        subscribers,
                        ..
                    } => {
                        record_subscriber(subscribers, view_id);
                        if let MarkdownImageSource::Local(path) = source
                            && revalidating.is_none()
                            && last_checked.elapsed() >= LOCAL_REVALIDATE_INTERVAL
                        {
                            *last_checked = Instant::now();
                            revalidate_local = Some((Arc::clone(path), *local_stamp));
                        }
                        immediate = Some(Ok(Arc::clone(image)));
                    }
                    ImageEntryState::Loading { waiting_views, .. } => {
                        if !waiting_views.contains(&view_id) {
                            waiting_views.push(view_id);
                        }
                    }
                    ImageEntryState::Failed { error, failed_at } => {
                        if failed_at.elapsed() >= FAILED_RETRY_COOLDOWN {
                            need_spawn = true;
                        } else {
                            immediate = Some(Err(error.clone()));
                        }
                    }
                }
            }
            None => {
                need_spawn = true;
            }
        }

        if let Some((path, stamp)) = revalidate_local {
            self.spawn_local_revalidation(&key, path, stamp, Some(view_id), cx);
        } else if need_spawn {
            self.spawn_load(key, source.clone(), Some(view_id), cx);
        }

        immediate
    }

    fn spawn_load(
        &mut self,
        key: String,
        source: MarkdownImageSource,
        initial_view: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
        let http_client = match &source {
            MarkdownImageSource::Remote(_) => Some(cx.http_client()),
            _ => None,
        };
        let svg_renderer = cx.svg_renderer();
        let disk_cache_dir = self.disk_cache_dir.clone();
        let key_for_finish = key.clone();
        let source_for_finish = source.clone();

        let task = cx.spawn(async move |this, cx| {
            let result: Result<LoadedPayload, String> = match source {
                MarkdownImageSource::Local(path) => {
                    cx.background_executor()
                        .spawn(async move {
                            let stamp = read_local_file_stamp(&path);
                            let bytes = fs::read(&path)
                                .map_err(|err| format!("Failed to read image: {err}"))?;
                            let path_hint = path.to_string_lossy();
                            let image = decode_full_render_image(
                                bytes,
                                None,
                                Some(path_hint.as_ref()),
                                svg_renderer,
                            )?;
                            Ok(LoadedPayload {
                                image,
                                local_stamp: stamp,
                                remote_meta: None,
                                revalidate_after_load: false,
                            })
                        })
                        .await
                }
                MarkdownImageSource::DataUri(uri) => {
                    cx.background_executor()
                        .spawn(async move {
                            let (bytes, mime) = parse_data_uri(uri.as_ref())?;
                            let image = decode_full_render_image(
                                bytes,
                                mime.as_deref(),
                                None,
                                svg_renderer,
                            )?;
                            Ok(LoadedPayload {
                                image,
                                local_stamp: None,
                                remote_meta: None,
                                revalidate_after_load: false,
                            })
                        })
                        .await
                }
                MarkdownImageSource::Remote(url) => {
                    let disk_hit = if let Some(dir) = disk_cache_dir.clone() {
                        let url_str = url.to_string();
                        let svg = svg_renderer.clone();
                        cx.background_executor()
                            .spawn(async move {
                                let (bytes, meta) = read_disk_cache_entry(&dir, &url_str)?;
                                let content_sha256 =
                                    meta.content_sha256.unwrap_or_else(|| sha256_hex(&bytes));
                                if let Ok(image) = decode_full_render_image(
                                    bytes,
                                    meta.content_type.as_deref(),
                                    Some(&url_str),
                                    svg,
                                ) {
                                    Some((
                                        image,
                                        RemoteCacheMeta {
                                            etag: meta.etag,
                                            last_modified: meta.last_modified,
                                            content_type: meta.content_type,
                                            content_sha256,
                                        },
                                    ))
                                } else {
                                    remove_disk_cache_entry(&dir, &url_str);
                                    None
                                }
                            })
                            .await
                    } else {
                        None
                    };

                    if let Some((image, remote_meta)) = disk_hit {
                        Ok(LoadedPayload {
                            image,
                            local_stamp: None,
                            remote_meta: Some(remote_meta),
                            revalidate_after_load: true,
                        })
                    } else if let Some(client) = http_client {
                        let url_str = url.to_string();
                        match fetch_remote_image(client, &url_str, None, None).await {
                            Ok(RemoteFetchOutcome::Fetched {
                                bytes,
                                content_type,
                                etag,
                                last_modified,
                                cache_control,
                            }) => {
                                cx.background_executor()
                                    .spawn(async move {
                                        let no_store =
                                            cache_control_has_no_store(cache_control.as_deref());
                                        let content_sha256 = sha256_hex(&bytes);
                                        let bytes_for_disk = (!no_store
                                            && disk_cache_dir.is_some())
                                        .then(|| bytes.clone());
                                        let image = decode_full_render_image(
                                            bytes,
                                            content_type.as_deref(),
                                            Some(&url_str),
                                            svg_renderer,
                                        )?;
                                        if let (Some(dir), Some(raw)) =
                                            (disk_cache_dir, bytes_for_disk)
                                        {
                                            let meta = DiskCacheMeta {
                                                url: url_str.clone(),
                                                etag: etag.clone(),
                                                last_modified: last_modified.clone(),
                                                content_type: content_type.clone(),
                                                content_sha256: Some(content_sha256.clone()),
                                                cached_at_unix: unix_now_secs(),
                                            };
                                            write_disk_cache_entry(&dir, &url_str, &raw, &meta);
                                        }
                                        Ok(LoadedPayload {
                                            image,
                                            local_stamp: None,
                                            remote_meta: Some(RemoteCacheMeta {
                                                etag,
                                                last_modified,
                                                content_type,
                                                content_sha256,
                                            }),
                                            revalidate_after_load: false,
                                        })
                                    })
                                    .await
                            }
                            Ok(RemoteFetchOutcome::NotModified { .. }) => {
                                Err("Unexpected 304 Not Modified".to_string())
                            }
                            Err(err) => Err(err),
                        }
                    } else {
                        Err("HTTP client unavailable".to_string())
                    }
                }
            };

            let _ = this.update(cx, |cache, cx| {
                cache.finish_load(&key_for_finish, &source_for_finish, result, cx);
            });
        });

        let tick = self.tick();
        let waiting_views = initial_view.into_iter().collect();
        self.entries.insert(
            key,
            CacheEntry {
                last_used: tick,
                state: ImageEntryState::Loading {
                    waiting_views,
                    task,
                },
            },
        );
    }

    fn finish_load(
        &mut self,
        key: &str,
        source: &MarkdownImageSource,
        result: Result<LoadedPayload, String>,
        cx: &mut Context<Self>,
    ) {
        let waiting_views = match self.entries.remove(key) {
            Some(CacheEntry {
                state: ImageEntryState::Loading { waiting_views, .. },
                ..
            }) => waiting_views,
            Some(CacheEntry {
                state: ImageEntryState::Loaded { image, .. },
                ..
            }) => {
                cx.drop_image(image, None);
                Vec::new()
            }
            _ => Vec::new(),
        };

        let tick = self.tick();
        let mut remote_revalidate: Option<(SharedUri, RemoteCacheMeta)> = None;

        match result {
            Ok(payload) => {
                let bytes = render_image_bytes(&payload.image);
                if payload.revalidate_after_load
                    && let (MarkdownImageSource::Remote(url), Some(meta)) =
                        (source, payload.remote_meta.clone())
                {
                    remote_revalidate = Some((url.clone(), meta));
                }
                let mut subscribers = Vec::new();
                for &view_id in &waiting_views {
                    record_subscriber(&mut subscribers, view_id);
                }
                self.entries.insert(
                    key.to_string(),
                    CacheEntry {
                        last_used: tick,
                        state: ImageEntryState::Loaded {
                            image: payload.image,
                            bytes,
                            local_stamp: payload.local_stamp,
                            remote_meta: payload.remote_meta,
                            last_checked: Instant::now(),
                            revalidating: None,
                            subscribers,
                        },
                    },
                );
            }
            Err(err) => {
                self.entries.insert(
                    key.to_string(),
                    CacheEntry {
                        last_used: tick,
                        state: ImageEntryState::Failed {
                            error: SharedString::from(err),
                            failed_at: Instant::now(),
                        },
                    },
                );
            }
        }

        self.prune_if_needed(key, cx);

        for view_id in waiting_views {
            cx.notify_entity_id(view_id);
        }

        if let Some((url, meta)) = remote_revalidate {
            self.spawn_remote_revalidation(key, url, meta, cx);
        }
    }

    fn spawn_local_revalidation(
        &mut self,
        key: &str,
        path: Arc<Path>,
        cached_stamp: Option<LocalFileStamp>,
        view_id: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
        let svg_renderer = cx.svg_renderer();
        let key_for_finish = key.to_string();
        let task = cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let cur_stamp = read_local_file_stamp(&path);
                    if cur_stamp.is_some() && cur_stamp == cached_stamp {
                        return RevalidationOutcome::Unchanged { remote_meta: None };
                    }
                    match fs::read(&path) {
                        Ok(bytes) => {
                            let hint = path.to_string_lossy();
                            match decode_full_render_image(
                                bytes,
                                None,
                                Some(hint.as_ref()),
                                svg_renderer,
                            ) {
                                Ok(image) => RevalidationOutcome::Replaced {
                                    image,
                                    local_stamp: cur_stamp,
                                    remote_meta: None,
                                },
                                Err(err) => RevalidationOutcome::Failed(err),
                            }
                        }
                        Err(err) => {
                            RevalidationOutcome::Failed(format!("Failed to read image: {err}"))
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |cache, cx| {
                cache.finish_revalidation(&key_for_finish, outcome, cx);
            });
        });

        if let Some(CacheEntry {
            state:
                ImageEntryState::Loaded {
                    revalidating,
                    subscribers,
                    ..
                },
            ..
        }) = self.entries.get_mut(key)
        {
            *revalidating = Some(task);
            if let Some(vid) = view_id {
                record_subscriber(subscribers, vid);
            }
        }
    }

    fn spawn_remote_revalidation(
        &mut self,
        key: &str,
        url: SharedUri,
        meta: RemoteCacheMeta,
        cx: &mut Context<Self>,
    ) {
        let http_client = cx.http_client();
        let svg_renderer = cx.svg_renderer();
        let disk_cache_dir = self.disk_cache_dir.clone();
        let key_for_finish = key.to_string();

        let task = cx.spawn(async move |this, cx| {
            let url_str = url.to_string();
            let outcome = fetch_remote_image(
                http_client,
                &url_str,
                meta.etag.as_deref(),
                meta.last_modified.as_deref(),
            )
            .await;

            let revalidation = match outcome {
                Ok(RemoteFetchOutcome::NotModified {
                    etag,
                    last_modified,
                    cache_control,
                }) => {
                    let no_store = cache_control_has_no_store(cache_control.as_deref());
                    let refreshed_remote = RemoteCacheMeta {
                        etag: etag.or(meta.etag),
                        last_modified: last_modified.or(meta.last_modified),
                        content_type: meta.content_type,
                        content_sha256: meta.content_sha256,
                    };
                    if let Some(dir) = disk_cache_dir {
                        let remote_for_disk = refreshed_remote.clone();
                        cx.background_executor()
                            .spawn(async move {
                                if no_store {
                                    remove_disk_cache_entry(&dir, &url_str);
                                } else {
                                    let disk_meta = DiskCacheMeta {
                                        url: url_str.clone(),
                                        etag: remote_for_disk.etag,
                                        last_modified: remote_for_disk.last_modified,
                                        content_type: remote_for_disk.content_type,
                                        content_sha256: Some(remote_for_disk.content_sha256),
                                        cached_at_unix: unix_now_secs(),
                                    };
                                    update_disk_cache_meta(&dir, &url_str, &disk_meta);
                                }
                            })
                            .await;
                    }
                    RevalidationOutcome::Unchanged {
                        remote_meta: Some(refreshed_remote),
                    }
                }
                Ok(RemoteFetchOutcome::Fetched {
                    bytes,
                    content_type,
                    etag,
                    last_modified,
                    cache_control,
                }) => {
                    cx.background_executor()
                        .spawn(async move {
                            let no_store = cache_control_has_no_store(cache_control.as_deref());
                            let new_sha256 = sha256_hex(&bytes);
                            let new_remote = RemoteCacheMeta {
                                etag: etag.clone(),
                                last_modified: last_modified.clone(),
                                content_type: content_type.clone(),
                                content_sha256: new_sha256.clone(),
                            };

                            if new_sha256 == meta.content_sha256 {
                                if let Some(dir) = disk_cache_dir {
                                    if no_store {
                                        remove_disk_cache_entry(&dir, &url_str);
                                    } else {
                                        let disk_meta = DiskCacheMeta {
                                            url: url_str.clone(),
                                            etag,
                                            last_modified,
                                            content_type,
                                            content_sha256: Some(new_sha256),
                                            cached_at_unix: unix_now_secs(),
                                        };
                                        update_disk_cache_meta(&dir, &url_str, &disk_meta);
                                    }
                                }
                                return RevalidationOutcome::Unchanged {
                                    remote_meta: Some(new_remote),
                                };
                            }

                            let bytes_for_disk =
                                (!no_store && disk_cache_dir.is_some()).then(|| bytes.clone());
                            match decode_full_render_image(
                                bytes,
                                content_type.as_deref(),
                                Some(&url_str),
                                svg_renderer,
                            ) {
                                Ok(image) => {
                                    if let Some(dir) = disk_cache_dir {
                                        if let Some(raw) = bytes_for_disk {
                                            let disk_meta = DiskCacheMeta {
                                                url: url_str.clone(),
                                                etag,
                                                last_modified,
                                                content_type,
                                                content_sha256: Some(new_sha256),
                                                cached_at_unix: unix_now_secs(),
                                            };
                                            write_disk_cache_entry(
                                                &dir, &url_str, &raw, &disk_meta,
                                            );
                                        } else {
                                            remove_disk_cache_entry(&dir, &url_str);
                                        }
                                    }
                                    RevalidationOutcome::Replaced {
                                        image,
                                        local_stamp: None,
                                        remote_meta: Some(new_remote),
                                    }
                                }
                                Err(_) => RevalidationOutcome::Unchanged { remote_meta: None },
                            }
                        })
                        .await
                }
                Err(_) => RevalidationOutcome::Unchanged { remote_meta: None },
            };

            let _ = this.update(cx, |cache, cx| {
                cache.finish_revalidation(&key_for_finish, revalidation, cx);
            });
        });

        if let Some(CacheEntry {
            state: ImageEntryState::Loaded { revalidating, .. },
            ..
        }) = self.entries.get_mut(key)
        {
            *revalidating = Some(task);
        }
    }

    fn finish_revalidation(
        &mut self,
        key: &str,
        outcome: RevalidationOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        let views_to_notify = match &mut entry.state {
            ImageEntryState::Loaded {
                image,
                bytes,
                local_stamp,
                remote_meta,
                last_checked,
                revalidating,
                subscribers,
            } => {
                *revalidating = None;
                *last_checked = Instant::now();
                match outcome {
                    RevalidationOutcome::Unchanged {
                        remote_meta: refreshed_meta,
                    } => {
                        if let Some(meta) = refreshed_meta {
                            *remote_meta = Some(meta);
                        }
                        Vec::new()
                    }
                    RevalidationOutcome::Replaced {
                        image: new_image,
                        local_stamp: new_stamp,
                        remote_meta: new_remote_meta,
                    } => {
                        let new_bytes = render_image_bytes(&new_image);
                        let old_image = std::mem::replace(image, new_image);
                        cx.drop_image(old_image, None);
                        *bytes = new_bytes;
                        if new_stamp.is_some() {
                            *local_stamp = new_stamp;
                        }
                        if new_remote_meta.is_some() {
                            *remote_meta = new_remote_meta;
                        }
                        subscribers.clone()
                    }
                    RevalidationOutcome::Failed(err) => {
                        let old_image = Arc::clone(image);
                        let views = std::mem::take(subscribers);
                        entry.state = ImageEntryState::Failed {
                            error: SharedString::from(err),
                            failed_at: Instant::now(),
                        };
                        cx.drop_image(old_image, None);
                        views
                    }
                }
            }
            _ => Vec::new(),
        };

        if !views_to_notify.is_empty() {
            self.prune_if_needed(key, cx);
            for view_id in views_to_notify {
                cx.notify_entity_id(view_id);
            }
        }
    }

    fn prune_if_needed(&mut self, protect_key: &str, cx: &mut Context<Self>) {
        let mut loaded_count = 0usize;
        let mut total_bytes = 0usize;
        let mut failed_count = 0usize;

        for entry in self.entries.values() {
            match &entry.state {
                ImageEntryState::Loaded { bytes, .. } => {
                    loaded_count += 1;
                    total_bytes = total_bytes.saturating_add(*bytes);
                }
                ImageEntryState::Failed { .. } => {
                    failed_count += 1;
                }
                ImageEntryState::Loading { .. } => {}
            }
        }

        if loaded_count > MAX_IN_MEMORY_IMAGES
            || (total_bytes > MAX_IN_MEMORY_BYTES && loaded_count > 1)
        {
            let mut candidates: Vec<(u64, String, usize)> = self
                .entries
                .iter()
                .filter_map(|(k, entry)| {
                    if k == protect_key {
                        return None;
                    }
                    match &entry.state {
                        ImageEntryState::Loaded { bytes, .. } => {
                            Some((entry.last_used, k.clone(), *bytes))
                        }
                        _ => None,
                    }
                })
                .collect();
            candidates.sort_by_key(|(used, _, _)| *used);

            for (_, k, bytes) in candidates {
                if loaded_count <= MAX_IN_MEMORY_IMAGES
                    && (total_bytes <= MAX_IN_MEMORY_BYTES || loaded_count <= 1)
                {
                    break;
                }
                if let Some(CacheEntry {
                    state: ImageEntryState::Loaded { image, .. },
                    ..
                }) = self.entries.remove(&k)
                {
                    cx.drop_image(image, None);
                    loaded_count = loaded_count.saturating_sub(1);
                    total_bytes = total_bytes.saturating_sub(bytes);
                }
            }
        }

        if failed_count > MAX_FAILED_ENTRIES {
            let mut failed: Vec<(u64, String)> = self
                .entries
                .iter()
                .filter_map(|(k, entry)| {
                    if k == protect_key {
                        return None;
                    }
                    matches!(entry.state, ImageEntryState::Failed { .. })
                        .then(|| (entry.last_used, k.clone()))
                })
                .collect();
            failed.sort_by_key(|(used, _)| *used);
            let drop_n = failed_count - MAX_FAILED_ENTRIES;
            for (_, k) in failed.into_iter().take(drop_n) {
                self.entries.remove(&k);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_for_test(&mut self, cx: &mut Context<Self>) {
        self.drop_all_images(cx);
        self.clock = 0;
    }

    #[cfg(test)]
    pub(crate) fn has_loaded_for_test(&self, source: &MarkdownImageSource) -> bool {
        matches!(
            self.entries.get(&source.cache_key()),
            Some(CacheEntry {
                state: ImageEntryState::Loaded { .. },
                ..
            })
        )
    }

    #[cfg(test)]
    pub(crate) fn loaded_dimensions_for_test(
        &self,
        source: &MarkdownImageSource,
    ) -> Option<(i32, i32)> {
        match self.entries.get(&source.cache_key()) {
            Some(CacheEntry {
                state: ImageEntryState::Loaded { image, .. },
                ..
            }) => {
                let sz = image.size(0);
                Some((sz.width.0, sz.height.0))
            }
            _ => None,
        }
    }
    #[cfg(test)]
    pub(crate) fn loaded_image_id_for_test(
        &self,
        source: &MarkdownImageSource,
    ) -> Option<gpui::ImageId> {
        match self.entries.get(&source.cache_key()) {
            Some(CacheEntry {
                state: ImageEntryState::Loaded { image, .. },
                ..
            }) => Some(image.id),
            _ => None,
        }
    }
}

fn record_subscriber(subscribers: &mut Vec<EntityId>, view_id: EntityId) {
    if subscribers.contains(&view_id) {
        return;
    }
    if subscribers.len() >= MAX_SUBSCRIBED_VIEWS {
        subscribers.remove(0);
    }
    subscribers.push(view_id);
}

trait NotifyEntityIdExt {
    fn notify_entity_id(&mut self, entity_id: EntityId);
}

impl<T> NotifyEntityIdExt for Context<'_, T> {
    fn notify_entity_id(&mut self, entity_id: EntityId) {
        (**self).notify(entity_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cache_control_no_store() {
        assert!(!cache_control_has_no_store(Some(
            "public, max-age=31536000"
        )));
        assert!(cache_control_has_no_store(Some(
            "private, NO-STORE, max-age=60"
        )));
        assert!(!cache_control_has_no_store(Some("no-cache")));
        assert!(!cache_control_has_no_store(None));
    }

    #[test]
    fn sniffs_common_image_formats_by_magic_and_hints() {
        assert_eq!(
            sniff_image_format(b"\x89PNG\r\n\x1a\nrest", None, None),
            Some(ImageFormat::PNG)
        );
        assert_eq!(
            sniff_image_format(b"\xff\xd8\xff\xe0rest", None, None),
            Some(ImageFormat::JPEG)
        );
        assert_eq!(
            sniff_image_format(b"GIF89a1234", None, None),
            Some(ImageFormat::GIF)
        );
        assert_eq!(
            sniff_image_format(b"RIFF1234WEBP", None, None),
            Some(ImageFormat::WEBP)
        );
        assert_eq!(
            sniff_image_format(
                b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
                None,
                None
            ),
            Some(ImageFormat::SVG)
        );
        assert_eq!(
            sniff_image_format(b"opaque", Some("image/png; charset=binary"), None),
            Some(ImageFormat::PNG)
        );
        assert_eq!(
            sniff_image_format(b"opaque", None, Some("https://example.com/a.webp?v=1")),
            Some(ImageFormat::WEBP)
        );
    }

    #[test]
    fn parses_base64_and_percent_encoded_data_uris() {
        let (bytes, mime) =
            parse_data_uri("data:image/png;base64,iVBORw0KGgo=").expect("valid base64 data uri");
        assert_eq!(mime.as_deref(), Some("image/png"));
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");

        let (svg_bytes, svg_mime) =
            parse_data_uri("data:image/svg+xml,%3Csvg%3E%3C/svg%3E").expect("svg data uri");
        assert_eq!(svg_mime.as_deref(), Some("image/svg+xml"));
        assert_eq!(svg_bytes, b"<svg></svg>");
    }

    #[test]
    fn disk_cache_roundtrip_and_lru_pruning() {
        let dir = std::env::temp_dir().join(format!(
            "aera_md_img_cache_test_{}_{}",
            std::process::id(),
            unix_now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create cache dir");

        let url1 = "https://example.com/1.png";
        let url2 = "https://example.com/2.png";
        let url3 = "https://example.com/3.png";

        let meta_for = |url: &str| DiskCacheMeta {
            url: url.to_string(),
            etag: Some("\"v1\"".to_string()),
            last_modified: None,
            content_type: Some("image/png".to_string()),
            content_sha256: Some(sha256_hex(&[1u8; 64])),
            cached_at_unix: unix_now_secs(),
        };

        write_disk_cache_entry(&dir, url1, &[1u8; 64], &meta_for(url1));
        std::thread::sleep(Duration::from_millis(20));
        write_disk_cache_entry(&dir, url2, &[2u8; 64], &meta_for(url2));
        std::thread::sleep(Duration::from_millis(20));
        write_disk_cache_entry(&dir, url3, &[3u8; 64], &meta_for(url3));

        let (b1, m1) = read_disk_cache_entry(&dir, url1).expect("entry 1");
        assert_eq!(b1.len(), 64);
        assert_eq!(m1.etag.as_deref(), Some("\"v1\""));

        let (bin3, _) = disk_cache_paths(&dir, url3);
        prune_disk_cache_dir_with_limits(&dir, Some(&bin3), 2, 1024);

        assert!(
            read_disk_cache_entry(&dir, url1).is_none(),
            "oldest entry should be pruned"
        );
        assert!(read_disk_cache_entry(&dir, url2).is_some());
        assert!(read_disk_cache_entry(&dir, url3).is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
