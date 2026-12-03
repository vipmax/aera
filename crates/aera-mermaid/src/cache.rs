use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

use gpui::{
    App, AppContext, Context, ParsedSvg, Pixels, RenderImage, SMOOTH_SVG_SCALE_FACTOR,
    SharedString, Size, Task, px, size,
};

use crate::render_to_svg;
use crate::theme::MermaidTheme;

#[derive(Clone)]
struct RenderSemaphore {
    tx: async_channel::Sender<()>,
    rx: async_channel::Receiver<()>,
}

impl Default for RenderSemaphore {
    fn default() -> Self {
        let concurrency = std::thread::available_parallelism()
            .map_or(2, std::num::NonZeroUsize::get)
            .clamp(2, 4);
        let (tx, rx) = async_channel::bounded(concurrency);
        for _ in 0..concurrency {
            let _ = tx.try_send(());
        }
        Self { tx, rx }
    }
}

impl RenderSemaphore {
    async fn acquire(&self) -> PermitGuard {
        let _ = self.rx.recv().await;
        PermitGuard(self.tx.clone())
    }
}

struct PermitGuard(async_channel::Sender<()>);

impl Drop for PermitGuard {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

/// Keeps `merman` layout cancellable when a cached entry or task is dropped.
#[derive(Clone)]
struct CancelOnDrop(merman::OperationControl);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Content-addressed key for cached Mermaid diagram renders.
#[derive(Clone, Debug)]
pub struct MermaidDiagramKey {
    hash: u64,
    pub contents: SharedString,
    pub scale_pct: u32,
    pub theme_fingerprint: u64,
}

impl MermaidDiagramKey {
    pub fn new(contents: impl Into<SharedString>, scale_pct: u32, theme_fingerprint: u64) -> Self {
        let contents: SharedString = contents.into();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        contents.as_ref().hash(&mut h);
        scale_pct.hash(&mut h);
        theme_fingerprint.hash(&mut h);
        Self {
            hash: h.finish(),
            contents,
            scale_pct,
            theme_fingerprint,
        }
    }

    /// Returns `true` if this key matches the given diagram parameters without allocating or hashing.
    #[inline]
    pub fn matches(&self, contents: &str, scale_pct: u32, theme_fingerprint: u64) -> bool {
        self.scale_pct == scale_pct
            && self.theme_fingerprint == theme_fingerprint
            && self.contents.as_ref() == contents
    }
}

impl PartialEq for MermaidDiagramKey {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash
            && self.scale_pct == other.scale_pct
            && self.theme_fingerprint == other.theme_fingerprint
            && self.contents.len() == other.contents.len()
            && self.contents == other.contents
    }
}

impl Eq for MermaidDiagramKey {}

impl Hash for MermaidDiagramKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash.hash(state);
    }
}

/// Status of a cached Mermaid diagram render.
#[derive(Clone, Debug)]
pub enum MermaidRenderStatus {
    Pending {
        fallback: Option<(Arc<RenderImage>, f32)>,
    },
    Ready {
        image: Arc<RenderImage>,
        rasterized_scale: f32,
    },
    Failed(SharedString),
}

pub struct CachedMermaidEntry {
    render_image: Arc<OnceLock<Result<Arc<RenderImage>, SharedString>>>,
    parsed_svg: Arc<OnceLock<Arc<ParsedSvg>>>,
    fallback_image: Option<(Arc<RenderImage>, f32)>,
    rasterized_scale: f32,
    _cancel: Option<CancelOnDrop>,
    _task: Task<()>,
}

impl std::fmt::Debug for CachedMermaidEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedMermaidEntry")
            .field("rasterized_scale", &self.rasterized_scale)
            .field("ready", &self.render_image.get().is_some())
            .finish_non_exhaustive()
    }
}

impl CachedMermaidEntry {
    pub fn status(&self) -> MermaidRenderStatus {
        match self.render_image.get() {
            Some(Ok(image)) => MermaidRenderStatus::Ready {
                image: image.clone(),
                rasterized_scale: self.rasterized_scale,
            },
            Some(Err(err)) => MermaidRenderStatus::Failed(err.clone()),
            None => MermaidRenderStatus::Pending {
                fallback: self.fallback_image.clone(),
            },
        }
    }

    pub fn is_pending(&self) -> bool {
        self.render_image.get().is_none()
    }

    pub fn is_parsed(&self) -> bool {
        self.parsed_svg.get().is_some()
    }

    pub fn natural_size(&self) -> Option<Size<Pixels>> {
        let (image, scale) = self
            .render_image
            .get()
            .and_then(|res| res.as_ref().ok())
            .map(|img| (img.as_ref(), self.rasterized_scale))
            .or_else(|| {
                self.fallback_image
                    .as_ref()
                    .map(|(img, s)| (img.as_ref(), *s))
            })?;
        Some(mermaid_base_size(image, scale))
    }

    fn drop_images(&self, cx: &mut App) {
        if let Some(Ok(image)) = self.render_image.get() {
            cx.drop_image(image.clone(), None);
        } else if let Some((fallback, _)) = &self.fallback_image {
            cx.drop_image(fallback.clone(), None);
        }
    }
}

fn sanitize_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(0.25, 4.0)
    } else {
        1.0
    }
}

/// Recovers the natural logical size (zoom `1.0`) of a rasterized Mermaid image.
pub fn mermaid_base_size(image: &RenderImage, rasterized_scale: f32) -> Size<Pixels> {
    let device_size = image.size(0);
    let safe_scale = if rasterized_scale.is_finite() {
        rasterized_scale
    } else {
        1.0
    };
    let device_scale = (SMOOTH_SVG_SCALE_FACTOR * safe_scale).max(0.01);
    size(
        px(device_size.width.0 as f32 / device_scale),
        px(device_size.height.0 as f32 / device_scale),
    )
}

/// Reusable async cache of rendered Mermaid diagrams for GPUI views.
#[derive(Default)]
pub struct MermaidCache {
    entries: HashMap<MermaidDiagramKey, Arc<CachedMermaidEntry>>,
    semaphore: RenderSemaphore,
}

impl std::fmt::Debug for MermaidCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MermaidCache")
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl MermaidCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &MermaidDiagramKey) -> Option<&Arc<CachedMermaidEntry>> {
        self.entries.get(key)
    }

    pub fn has_pending(&self) -> bool {
        self.entries.values().any(|e| e.is_pending())
    }

    /// Returns the existing cached entry or spawns a background render task.
    pub fn get_or_spawn<V: 'static>(
        &mut self,
        key: MermaidDiagramKey,
        zoom: f32,
        theme: Arc<MermaidTheme>,
        cx: &mut Context<V>,
    ) -> Arc<CachedMermaidEntry> {
        if let Some(existing) = self.entries.get(&key) {
            return existing.clone();
        }
        let zoom = sanitize_zoom(zoom);

        // Reuse an older raster for the same diagram contents (e.g. across theme changes)
        // as a temporary fallback so the diagram doesn't flash blank.
        let fallback = self
            .entries
            .iter()
            .find(|(k, _)| k.contents == key.contents)
            .and_then(|(_, entry)| {
                entry
                    .render_image
                    .get()
                    .and_then(|res| res.as_ref().ok().cloned())
                    .map(|img| (img, entry.rasterized_scale))
                    .or_else(|| entry.fallback_image.clone())
            });

        let entry = Arc::new(spawn_full_render(
            &key,
            zoom,
            theme,
            fallback,
            self.semaphore.clone(),
            cx,
        ));
        self.entries.insert(key, entry.clone());
        entry
    }

    /// Re-rasterizes an already-parsed diagram at `zoom` without re-running Mermaid layout or SVG parsing.
    pub fn rerasterize<V: 'static>(
        &mut self,
        key: &MermaidDiagramKey,
        zoom: f32,
        cx: &mut Context<V>,
    ) {
        let zoom = sanitize_zoom(zoom);
        let Some(cached) = self.entries.get_mut(key) else {
            return;
        };
        let Some(parsed_svg) = cached.parsed_svg.get().cloned() else {
            return;
        };
        if (cached.rasterized_scale - zoom).abs() < 0.001 {
            return;
        }
        let new_fallback = match cached
            .render_image
            .get()
            .and_then(|result| result.as_ref().ok())
        {
            Some(image) => Some((image.clone(), cached.rasterized_scale)),
            None => cached.fallback_image.clone(),
        };
        let scale_factor = key.scale_pct as f32 / 100.0 * zoom;
        *cached = Arc::new(spawn_reraster(
            parsed_svg,
            scale_factor,
            zoom,
            new_fallback,
            self.semaphore.clone(),
            cx,
        ));
    }

    /// Retains only `keep` keys and releases GPU images for all evicted entries.
    pub fn retain(&mut self, keep: &HashSet<MermaidDiagramKey>, cx: &mut App) {
        self.entries.retain(|key, entry| {
            let kept = keep.contains(key);
            if !kept {
                entry.drop_images(cx);
            }
            kept
        });
    }

    /// Drops all cached GPU images and clears the cache.
    pub fn clear(&mut self, cx: &mut App) {
        for entry in self.entries.values() {
            entry.drop_images(cx);
        }
        self.entries.clear();
    }
}

fn spawn_full_render<V: 'static>(
    key: &MermaidDiagramKey,
    zoom: f32,
    theme: Arc<MermaidTheme>,
    fallback_image: Option<(Arc<RenderImage>, f32)>,
    semaphore: RenderSemaphore,
    cx: &mut Context<V>,
) -> CachedMermaidEntry {
    let render_image = Arc::new(OnceLock::<Result<Arc<RenderImage>, SharedString>>::new());
    let parsed_svg = Arc::new(OnceLock::<Arc<ParsedSvg>>::new());
    let svg_renderer = cx.svg_renderer();
    let control = merman::OperationControl::new();
    let cancel_guard = CancelOnDrop(control.clone());
    let contents = key.contents.clone();
    let scale_pct = key.scale_pct;

    let task = cx.spawn({
        let render_image = render_image.clone();
        let parsed_svg = parsed_svg.clone();
        let fallback_for_drop = fallback_image.clone();
        let control = control.clone();
        async move |this, cx| {
            let value = cx
                .background_spawn(async move {
                    let _permit = semaphore.acquire().await;
                    if control.is_cancelled() {
                        return Err(SharedString::from("render cancelled"));
                    }
                    let svg_string =
                        render_to_svg(contents.as_ref(), &theme, &svg_renderer, Some(&control))
                            .map_err(|err| SharedString::from(format!("{err:#}")))?;
                    let tree = svg_renderer
                        .parse_svg(svg_string.as_bytes())
                        .map_err(|err| SharedString::from(err.to_string()))?;
                    let tree = Arc::new(tree);
                    let scale = (scale_pct as f32 / 100.0 * zoom).clamp(0.1, 8.0);
                    let image = svg_renderer
                        .render_parsed(&tree, scale)
                        .map_err(|err| SharedString::from(err.to_string()))?;
                    Ok((tree, image))
                })
                .await;

            let result = match value {
                Ok((tree, image)) => {
                    let _ = parsed_svg.set(tree);
                    Ok(image)
                }
                Err(err) => Err(err),
            };
            let _ = render_image.set(result);
            let _ = this.update(cx, |_, cx| {
                if let Some((fallback, _)) = fallback_for_drop {
                    cx.drop_image(fallback, None);
                }
                cx.notify();
            });
        }
    });

    CachedMermaidEntry {
        render_image,
        parsed_svg,
        fallback_image,
        rasterized_scale: zoom,
        _cancel: Some(cancel_guard),
        _task: task,
    }
}

fn spawn_reraster<V: 'static>(
    parsed_svg: Arc<ParsedSvg>,
    scale_factor: f32,
    rasterized_scale: f32,
    fallback_image: Option<(Arc<RenderImage>, f32)>,
    semaphore: RenderSemaphore,
    cx: &mut Context<V>,
) -> CachedMermaidEntry {
    let render_image = Arc::new(OnceLock::<Result<Arc<RenderImage>, SharedString>>::new());
    let parsed_svg_cell = Arc::new(OnceLock::new());
    let _ = parsed_svg_cell.set(parsed_svg.clone());
    let svg_renderer = cx.svg_renderer();
    let safe_scale_factor = if scale_factor.is_finite() {
        scale_factor.clamp(0.1, 8.0)
    } else {
        1.0
    };

    let task = cx.spawn({
        let render_image = render_image.clone();
        let fallback_for_drop = fallback_image.clone();
        async move |this, cx| {
            let value = cx
                .background_spawn(async move {
                    let _permit = semaphore.acquire().await;
                    svg_renderer
                        .render_parsed(&parsed_svg, safe_scale_factor)
                        .map_err(|err| SharedString::from(err.to_string()))
                })
                .await;
            let _ = render_image.set(value);
            let _ = this.update(cx, |_, cx| {
                if let Some((fallback, _)) = fallback_for_drop {
                    cx.drop_image(fallback, None);
                }
                cx.notify();
            });
        }
    });

    CachedMermaidEntry {
        render_image,
        parsed_svg: parsed_svg_cell,
        fallback_image,
        rasterized_scale,
        _cancel: None,
        _task: task,
    }
}
