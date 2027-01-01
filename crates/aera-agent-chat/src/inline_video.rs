//! Inline video attachment rendering and playback controls (macOS host-backed).
//!
//! Renders natively playable macOS video attachments inline with the same sizing and visual
//! polish as inline images: first-frame poster, centered play button, interactive timeline
//! scrubber, mute toggle, and fullscreen viewer launch.
//!
//! Platform-specific `AVFoundation` / `CoreVideo` decoding is supplied by the host app via
//! [`set_inline_video_backend`] so `aera-agent-chat` remains 100% safe Rust and non-macOS
//! platforms gracefully fall back to compact file pills.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, EventEmitter, FontWeight, Global, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, PinchEvent, Pixels, Point, RenderImage, ScrollEvent,
    SharedString, Task, WeakEntity, Window, canvas, div, img, prelude::*, px, rgb, rgba, svg,
};

use crate::agent_panel::HeaderTooltip;
use crate::inline_image::{
    INLINE_IMAGE_FALLBACK_SIZE, INLINE_ZOOM_SNAP_CLICK, INLINE_ZOOM_SNAP_GESTURE, INLINE_ZOOM_STEP,
    LocalImageStamp, compute_inline_zoom_bounds, fit_inline_image_size,
    inline_zoom_factor_from_pinch, inline_zoom_factor_from_scroll, is_native_macos_video_path,
    local_image_stamp, sanitized_inline_zoom, scaled_inline_image_size,
};
use crate::theme::ChatTheme;

const MAX_CACHED_VIDEO_POSTERS: usize = 48;
const PAUSED_FRAME_POLL_BUDGET: u8 = 24;

const PLAY_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><path d="M4.2 2.8a.75.75 0 0 1 1.13-.65l8.1 4.95a.75.75 0 0 1 0 1.28l-8.1 4.95A.75.75 0 0 1 4.2 12.7V2.8Z"/></svg>"#;
const PAUSE_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><rect x="3.5" y="2.5" width="3.2" height="11" rx="0.9"/><rect x="9.3" y="2.5" width="3.2" height="11" rx="0.9"/></svg>"#;
const VOLUME_ON_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2.2 6.2h2.5l3.3-2.9v9.4L4.7 9.8H2.2z"/><path d="M10.7 5.6a3.4 3.4 0 0 1 0 4.8"/><path d="M12.8 3.8a6 6 0 0 1 0 8.4"/></svg>"#;
const VOLUME_OFF_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2.2 6.2h2.5l3.3-2.9v9.4L4.7 9.8H2.2z"/><path d="m10.8 6 3.2 4"/><path d="m14 6-3.2 4"/></svg>"#;
const EXPAND_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M9.8 2.6h3.6v3.6"/><path d="m9.4 6.6 4-4"/><path d="M6.2 13.4H2.6V9.8"/><path d="m6.6 9.4-4 4"/></svg>"#;

/// Metadata and decoded first-frame BGRA8 pixels returned by [`InlineVideoBackend::probe`].
#[derive(Clone, Debug)]
pub struct InlineVideoProbeResult {
    pub natural_width: u32,
    pub natural_height: u32,
    pub duration_secs: f64,
    pub poster_width: u32,
    pub poster_height: u32,
    /// Tightly packed premultiplied `BGRA8` pixels (`poster_width * poster_height * 4` bytes).
    pub poster_bgra: Vec<u8>,
}

/// High-level readiness state of an [`InlineVideoPlayer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineVideoPlayerStatus {
    Loading,
    Ready,
    Failed,
}

/// Per-frame snapshot returned by [`InlineVideoPlayer::poll`].
#[derive(Clone, Copy, Debug)]
pub struct InlineVideoSnapshot {
    pub status: InlineVideoPlayerStatus,
    pub current_secs: f64,
    pub duration_secs: f64,
    pub is_playing: bool,
    pub frame_updated: bool,
}

/// Host-supplied live playback session for a single inline video card.
pub trait InlineVideoPlayer: std::fmt::Debug {
    fn poll(&mut self) -> InlineVideoSnapshot;
    fn render_frame(&self) -> Option<AnyElement>;
    fn is_playing(&self) -> bool;
    fn is_muted(&self) -> bool;
    fn play(&mut self);
    fn pause(&mut self);
    fn toggle_muted(&mut self);
    fn seek_to_seconds(&mut self, seconds: f64, exact: bool);
}

/// Host-supplied video probing and player factory registered on macOS.
pub trait InlineVideoBackend: Send + Sync + std::fmt::Debug + 'static {
    /// Extracts dimensions, duration, and first-frame BGRA8 pixels on a background thread.
    fn probe(&self, path: &Path) -> Option<InlineVideoProbeResult>;
    /// Opens a live player on the UI thread for inline playback or scrubbing.
    fn open_player(&self, path: &Path, autoplay: bool) -> Option<Box<dyn InlineVideoPlayer>>;
}

#[derive(Clone, Debug)]
struct InlineVideoHost {
    backend: Arc<dyn InlineVideoBackend>,
}

impl Global for InlineVideoHost {}

/// Registers the host inline video backend (called on macOS during app initialization).
pub fn set_inline_video_backend(backend: Arc<dyn InlineVideoBackend>, cx: &mut App) {
    cx.set_global(InlineVideoHost { backend });
}

/// Returns `true` if a host inline video backend is registered.
#[must_use]
pub fn has_inline_video_backend(cx: &App) -> bool {
    cx.try_global::<InlineVideoHost>().is_some()
}

fn inline_video_backend(cx: &App) -> Option<Arc<dyn InlineVideoBackend>> {
    cx.try_global::<InlineVideoHost>()
        .map(|h| Arc::clone(&h.backend))
}

#[derive(Default)]
struct ActiveInlineVideoPlayback {
    active: Option<WeakEntity<InlineVideoView>>,
}

impl Global for ActiveInlineVideoPlayback {}

/// Pauses whichever inline video is currently playing (e.g. when opening the fullscreen viewer
/// or starting playback in another inline video).
pub fn pause_active_inline_video(cx: &mut App) {
    pause_active_inline_video_except(None, cx);
}

fn pause_active_inline_video_except(except_id: Option<gpui::EntityId>, cx: &mut App) {
    let prev = cx
        .try_global::<ActiveInlineVideoPlayback>()
        .and_then(|g| g.active.clone());
    let Some(weak) = prev else {
        return;
    };
    if let Some(id) = except_id
        && weak.entity_id() == id
    {
        return;
    }
    if let Some(entity) = weak.upgrade() {
        entity.update(cx, InlineVideoView::pause_from_coordinator);
    }
    if cx.has_global::<ActiveInlineVideoPlayback>() {
        let g = cx.global_mut::<ActiveInlineVideoPlayback>();
        if g.active
            .as_ref()
            .is_some_and(|w| w.entity_id() == weak.entity_id())
        {
            g.active = None;
        }
    }
}

fn register_active_inline_video(weak: WeakEntity<InlineVideoView>, cx: &mut App) {
    pause_active_inline_video_except(Some(weak.entity_id()), cx);
    if cx.has_global::<ActiveInlineVideoPlayback>() {
        cx.global_mut::<ActiveInlineVideoPlayback>().active = Some(weak);
    } else {
        cx.set_global(ActiveInlineVideoPlayback { active: Some(weak) });
    }
}

fn clear_active_inline_video_if_matches(entity_id: gpui::EntityId, cx: &mut App) {
    if cx.has_global::<ActiveInlineVideoPlayback>() {
        let g = cx.global_mut::<ActiveInlineVideoPlayback>();
        if g.active
            .as_ref()
            .is_some_and(|w| w.entity_id() == entity_id)
        {
            g.active = None;
        }
    }
}

/// Returns `true` when `path` should attempt inline video rendering on this platform.
#[must_use]
pub(crate) fn is_inline_video_candidate(path: &Path, is_dir: bool, cx: &App) -> bool {
    !is_dir && has_inline_video_backend(cx) && is_native_macos_video_path(path)
}

#[derive(Clone, Debug)]
pub(crate) struct CachedVideoPoster {
    pub(crate) natural_width: u32,
    pub(crate) natural_height: u32,
    pub(crate) duration_secs: f64,
    pub(crate) poster: Option<Arc<RenderImage>>,
}

#[derive(Clone)]
enum CachedPosterEntryState {
    Ready(CachedVideoPoster),
    Failed,
}

struct CachedPosterEntry {
    stamp: Option<LocalImageStamp>,
    last_used: u64,
    state: CachedPosterEntryState,
}

#[derive(Default)]
struct InlineVideoPosterCache {
    entries: HashMap<PathBuf, CachedPosterEntry>,
    clock: u64,
}

impl Global for InlineVideoPosterCache {}

impl InlineVideoPosterCache {
    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn get(
        &mut self,
        path: &Path,
        stamp: Option<LocalImageStamp>,
    ) -> Option<CachedPosterEntryState> {
        let tick = self.tick();
        let entry = self.entries.get_mut(path)?;
        if entry.stamp != stamp {
            return None;
        }
        entry.last_used = tick;
        Some(entry.state.clone())
    }

    fn insert(
        &mut self,
        path: PathBuf,
        stamp: Option<LocalImageStamp>,
        state: CachedPosterEntryState,
    ) -> Vec<Arc<RenderImage>> {
        let tick = self.tick();
        let mut dropped = Vec::new();
        if let Some(old) = self.entries.insert(
            path,
            CachedPosterEntry {
                stamp,
                last_used: tick,
                state,
            },
        ) && let CachedPosterEntryState::Ready(p) = old.state
            && let Some(img) = p.poster
        {
            dropped.push(img);
        }
        if self.entries.len() > MAX_CACHED_VIDEO_POSTERS {
            let drop_n = self.entries.len() - MAX_CACHED_VIDEO_POSTERS;
            let mut ages: Vec<(u64, PathBuf)> = self
                .entries
                .iter()
                .map(|(k, v)| (v.last_used, k.clone()))
                .collect();
            ages.sort_by_key(|(age, _)| *age);
            for (_, key) in ages.into_iter().take(drop_n) {
                if let Some(evicted) = self.entries.remove(&key)
                    && let CachedPosterEntryState::Ready(p) = evicted.state
                    && let Some(img) = p.poster
                {
                    dropped.push(img);
                }
            }
        }
        dropped
    }
}

fn lookup_cached_poster(
    path: &Path,
    stamp: Option<LocalImageStamp>,
    cx: &mut App,
) -> Option<CachedPosterEntryState> {
    if !cx.has_global::<InlineVideoPosterCache>() {
        return None;
    }
    cx.global_mut::<InlineVideoPosterCache>().get(path, stamp)
}

fn store_cached_poster(
    path: PathBuf,
    stamp: Option<LocalImageStamp>,
    state: CachedPosterEntryState,
    cx: &mut App,
) {
    let dropped = if cx.has_global::<InlineVideoPosterCache>() {
        cx.global_mut::<InlineVideoPosterCache>()
            .insert(path, stamp, state)
    } else {
        let mut cache = InlineVideoPosterCache::default();
        let dropped = cache.insert(path, stamp, state);
        cx.set_global(cache);
        dropped
    };
    for render_img in dropped {
        cx.drop_image(render_img, None);
    }
}

fn build_poster_render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;
    if bgra.len() != expected {
        return None;
    }
    let buf = image::RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(buf)
    ])))
}

/// Computes scaled display dimensions `(width, height)` for an inline video card at `zoom`,
/// matching inline image bounds (`440×280` at `1.0×`) and zoom clamping.
#[must_use]
pub fn scaled_inline_video_size(
    nat_w: u32,
    nat_h: u32,
    zoom: f32,
    avail_w: Option<f32>,
) -> (f32, f32) {
    scaled_inline_image_size(nat_w, nat_h, zoom, avail_w)
}

/// Formats a video timestamp as `M:SS` or `H:MM:SS`.
#[must_use]
pub fn format_inline_video_time(seconds: f64, _duration_secs: f64) -> String {
    let clamped = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let secs = clamped.floor() as u64;
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem_secs = secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{rem_secs:02}")
    } else {
        format!("{mins}:{rem_secs:02}")
    }
}

/// Computes a clamped `[0.0, 1.0]` fraction from a pointer X coordinate and scrubber track bounds.
#[must_use]
pub fn scrub_fraction_from_x(pointer_x: f32, track_left: f32, track_width: f32) -> f64 {
    if !pointer_x.is_finite()
        || !track_left.is_finite()
        || !track_width.is_finite()
        || track_width <= 1.0
    {
        return 0.0;
    }
    f64::from(((pointer_x - track_left) / track_width).clamp(0.0, 1.0))
}

/// Stable cache key identifying an inline video slot inside `ChatView`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum InlineVideoSlotKey {
    Sent { item_id: u64, file_ix: usize },
    Queued { queue_id: u64, file_ix: usize },
}

/// Events emitted by [`InlineVideoView`] to its host (`ChatView` or `PromptInput`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InlineVideoEvent {
    ProbeFinished { playable: bool },
    OpenFullscreen { path: PathBuf },
    RemoveRequested,
    ContextMenuRequested { anchor: Point<Pixels> },
    ZoomBy { factor: f32, snap_threshold: f32 },
    ResetZoom,
}

#[derive(Clone)]
enum ProbeState {
    Loading,
    Ready(CachedVideoPoster),
    Failed,
}

/// Self-contained inline video player card rendered inside the composer, queued prompts, and
/// sent user messages on macOS.
pub(crate) struct InlineVideoView {
    slot_id: u64,
    path: PathBuf,
    label: SharedString,
    tooltip_path: Option<SharedString>,
    max_width: Option<f32>,
    zoom: f32,
    zoomable: bool,
    show_zoom_pill: bool,
    removable: bool,
    selected: bool,
    debug_tag: &'static str,
    probe_state: ProbeState,
    probe_task: Option<Task<()>>,
    player: Option<Box<dyn InlineVideoPlayer>>,
    current_secs: f64,
    duration_secs: f64,
    pending_frame_polls: u8,
    scrubbing: bool,
    was_playing_before_scrub: bool,
    scrub_target_secs: f64,
    scrubber_bounds: Rc<Cell<Bounds<Pixels>>>,
    scrubber_hover_frac: Option<f32>,
    hovered: bool,
}

impl std::fmt::Debug for InlineVideoView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineVideoView")
            .field("slot_id", &self.slot_id)
            .field("path", &self.path)
            .field("removable", &self.removable)
            .field("has_player", &self.player.is_some())
            .field("current_secs", &self.current_secs)
            .field("duration_secs", &self.duration_secs)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<InlineVideoEvent> for InlineVideoView {}

impl InlineVideoView {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        slot_id: u64,
        path: PathBuf,
        label: SharedString,
        tooltip_path: Option<SharedString>,
        max_width: Option<f32>,
        zoom: f32,
        zoomable: bool,
        show_zoom_pill: bool,
        removable: bool,
        debug_tag: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        let entity_id = cx.entity_id();
        cx.on_release(move |this: &mut Self, cx| {
            this.player = None;
            clear_active_inline_video_if_matches(entity_id, cx);
        })
        .detach();

        let stamp = local_image_stamp(&path);
        let cached = lookup_cached_poster(&path, stamp, cx);
        let (probe_state, duration_secs, probe_task) = match cached {
            Some(CachedPosterEntryState::Ready(poster)) => {
                let dur = poster.duration_secs;
                (ProbeState::Ready(poster), dur, None)
            }
            Some(CachedPosterEntryState::Failed) => (ProbeState::Failed, 0.0, None),
            None => {
                let task = Self::spawn_probe(path.clone(), stamp, cx);
                (ProbeState::Loading, 0.0, Some(task))
            }
        };

        Self {
            slot_id,
            path,
            label,
            tooltip_path,
            max_width,
            zoom: sanitized_inline_zoom(zoom),
            zoomable,
            show_zoom_pill,
            removable,
            selected: false,
            debug_tag,
            probe_state,
            probe_task,
            player: None,
            current_secs: 0.0,
            duration_secs,
            pending_frame_polls: 0,
            scrubbing: false,
            was_playing_before_scrub: false,
            scrub_target_secs: 0.0,
            scrubber_bounds: Rc::new(Cell::new(Bounds::default())),
            scrubber_hover_frac: None,
            hovered: false,
        }
    }

    fn spawn_probe(
        path: PathBuf,
        stamp: Option<LocalImageStamp>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let Some(backend) = inline_video_backend(cx) else {
            return cx.spawn(async move |weak, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.probe_state = ProbeState::Failed;
                    cx.emit(InlineVideoEvent::ProbeFinished { playable: false });
                    cx.notify();
                });
            });
        };
        cx.spawn(async move |weak, cx| {
            let probe_path = path.clone();
            let probed = cx
                .background_executor()
                .spawn(async move {
                    let res = backend.probe(&probe_path)?;
                    let poster = build_poster_render_image(
                        res.poster_width,
                        res.poster_height,
                        res.poster_bgra,
                    );
                    Some(CachedVideoPoster {
                        natural_width: res.natural_width.max(1),
                        natural_height: res.natural_height.max(1),
                        duration_secs: if res.duration_secs.is_finite() && res.duration_secs >= 0.0
                        {
                            res.duration_secs
                        } else {
                            0.0
                        },
                        poster,
                    })
                })
                .await;

            let _ = weak.update(cx, |this, cx| {
                this.probe_task = None;
                if let Some(poster) = probed {
                    this.duration_secs = poster.duration_secs;
                    store_cached_poster(
                        path,
                        stamp,
                        CachedPosterEntryState::Ready(poster.clone()),
                        cx,
                    );
                    this.probe_state = ProbeState::Ready(poster);
                    cx.emit(InlineVideoEvent::ProbeFinished { playable: true });
                } else {
                    store_cached_poster(path, stamp, CachedPosterEntryState::Failed, cx);
                    this.probe_state = ProbeState::Failed;
                    cx.emit(InlineVideoEvent::ProbeFinished { playable: false });
                }
                cx.notify();
            });
        })
    }

    pub(crate) fn is_failed(&self) -> bool {
        matches!(self.probe_state, ProbeState::Failed)
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.player.as_ref().is_some_and(|p| p.is_playing())
    }

    pub(crate) fn natural_size(&self) -> (u32, u32) {
        match &self.probe_state {
            ProbeState::Ready(p) => (p.natural_width, p.natural_height),
            ProbeState::Loading | ProbeState::Failed => INLINE_IMAGE_FALLBACK_SIZE,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_host_props(
        &mut self,
        label: SharedString,
        tooltip_path: Option<SharedString>,
        max_width: Option<f32>,
        zoom: f32,
        show_zoom_pill: bool,
        selected: bool,
        cx: &mut Context<Self>,
    ) {
        let next_zoom = sanitized_inline_zoom(zoom);
        let width_changed = match (self.max_width, max_width) {
            (Some(a), Some(b)) => (a - b).abs() > 0.5,
            (None, None) => false,
            _ => true,
        };
        let zoom_changed = (self.zoom - next_zoom).abs() > 0.001;
        let changed = self.label != label
            || self.tooltip_path != tooltip_path
            || width_changed
            || zoom_changed
            || self.show_zoom_pill != show_zoom_pill
            || self.selected != selected;
        if changed {
            self.label = label;
            self.tooltip_path = tooltip_path;
            self.max_width = max_width;
            self.zoom = next_zoom;
            self.show_zoom_pill = show_zoom_pill;
            self.selected = selected;
            cx.notify();
        }
    }

    /// Pauses playback if active and releases the underlying native decoder/surfaces so
    /// offscreen inline videos do not hoard hardware `VideoToolbox` slots or `IOSurface` memory.
    /// Playback position (`current_secs`) is preserved so resuming seeks back seamlessly.
    pub(crate) fn pause_and_release_player(&mut self, cx: &mut Context<Self>) {
        if let Some(mut player) = self.player.take() {
            let was_playing = player.is_playing();
            if was_playing {
                player.pause();
                clear_active_inline_video_if_matches(cx.entity_id(), cx);
            }
            drop(player);
            self.pending_frame_polls = 0;
            if was_playing {
                cx.notify();
            }
        }
    }

    #[must_use]
    pub(crate) fn has_player(&self) -> bool {
        self.player.is_some()
    }

    fn pause_from_coordinator(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.player.as_mut()
            && player.is_playing()
        {
            player.pause();
            self.pending_frame_polls = 0;
            cx.notify();
        }
    }

    fn ensure_player(&mut self, autoplay: bool, cx: &mut Context<Self>) -> bool {
        if self.player.is_some() {
            return true;
        }
        let Some(backend) = inline_video_backend(cx) else {
            return false;
        };
        let Some(mut player) = backend.open_player(&self.path, autoplay) else {
            return false;
        };
        if self.current_secs > 0.05
            && (self.duration_secs <= 0.0 || self.current_secs < self.duration_secs - 0.1)
        {
            player.seek_to_seconds(self.current_secs, true);
        }
        self.player = Some(player);
        self.pending_frame_polls = PAUSED_FRAME_POLL_BUDGET;
        true
    }

    fn play(&mut self, cx: &mut Context<Self>) {
        if !self.ensure_player(true, cx) {
            self.open_fullscreen(cx);
            return;
        }
        let weak = cx.weak_entity();
        register_active_inline_video(weak, cx);
        if let Some(player) = self.player.as_mut() {
            if self.duration_secs > 0.0 && self.current_secs >= (self.duration_secs - 0.08).max(0.0)
            {
                self.current_secs = 0.0;
                player.seek_to_seconds(0.0, true);
            }
            if !player.is_playing() {
                player.play();
            }
        }
        self.pending_frame_polls = PAUSED_FRAME_POLL_BUDGET;
        cx.notify();
    }

    fn pause(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.player.as_mut() {
            player.pause();
        }
        clear_active_inline_video_if_matches(cx.entity_id(), cx);
        self.pending_frame_polls = 0;
        cx.notify();
    }

    fn toggle_play_pause(&mut self, cx: &mut Context<Self>) {
        if self.is_playing() {
            self.pause(cx);
        } else {
            self.play(cx);
        }
    }

    fn toggle_muted(&mut self, cx: &mut Context<Self>) {
        if !self.ensure_player(false, cx) {
            return;
        }
        if let Some(player) = self.player.as_mut() {
            player.toggle_muted();
        }
        cx.notify();
    }

    fn open_fullscreen(&mut self, cx: &mut Context<Self>) {
        self.pause(cx);
        cx.emit(InlineVideoEvent::OpenFullscreen {
            path: self.path.clone(),
        });
    }

    fn begin_scrub(&mut self, pointer_x: f32, cx: &mut Context<Self>) {
        if self.duration_secs <= 0.0 {
            return;
        }
        if !self.ensure_player(false, cx) {
            return;
        }
        self.was_playing_before_scrub = self.is_playing();
        if self.was_playing_before_scrub
            && let Some(player) = self.player.as_mut()
        {
            player.pause();
        }
        self.scrubbing = true;
        self.update_scrub(pointer_x, cx);
    }

    fn update_scrub(&mut self, pointer_x: f32, cx: &mut Context<Self>) {
        if !self.scrubbing || self.duration_secs <= 0.0 {
            return;
        }
        let b = self.scrubber_bounds.get();
        let frac = scrub_fraction_from_x(pointer_x, f32::from(b.origin.x), f32::from(b.size.width));
        let target = frac * self.duration_secs;
        self.scrub_target_secs = target;
        self.current_secs = target;
        if let Some(player) = self.player.as_mut() {
            player.seek_to_seconds(target, false);
        }
        self.pending_frame_polls = PAUSED_FRAME_POLL_BUDGET;
        cx.notify();
    }

    fn finish_scrub(&mut self, cx: &mut Context<Self>) {
        if !self.scrubbing {
            return;
        }
        self.scrubbing = false;
        let target = self.scrub_target_secs;
        self.current_secs = target;
        if let Some(player) = self.player.as_mut() {
            player.seek_to_seconds(target, true);
        }
        if self.was_playing_before_scrub {
            self.play(cx);
        } else {
            self.pending_frame_polls = PAUSED_FRAME_POLL_BUDGET;
            cx.notify();
        }
    }

    fn zoom_metrics(&self) -> (f32, f32, f32, bool, bool) {
        let (nat_w, nat_h) = self.natural_size();
        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
        let (min_z, max_z) =
            compute_inline_zoom_bounds(base_w, base_h, nat_w, nat_h, self.max_width);
        let clamped_zoom = sanitized_inline_zoom(self.zoom).clamp(min_z, max_z);
        let (disp_w, disp_h) = scaled_inline_video_size(nat_w, nat_h, clamped_zoom, self.max_width);
        let can_zoom_out = clamped_zoom > min_z + 0.01;
        let can_zoom_in = clamped_zoom < max_z - 0.01;
        (disp_w, disp_h, clamped_zoom, can_zoom_out, can_zoom_in)
    }

    #[cfg(test)]
    pub(crate) fn test_current_secs(&self) -> f64 {
        self.current_secs
    }

    #[cfg(test)]
    pub(crate) fn test_duration_secs(&self) -> f64 {
        self.duration_secs
    }

    #[cfg(test)]
    pub(crate) fn test_is_ready(&self) -> bool {
        matches!(self.probe_state, ProbeState::Ready(_))
    }
}

impl gpui::Render for InlineVideoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ChatTheme::global(cx);
        let (disp_w, disp_h, clamped_zoom, can_zoom_out, can_zoom_in) = self.zoom_metrics();

        // Poll active live player and schedule animation frames only while playback/decoding
        // needs them (0 frames/sec when paused and settled).
        let mut player_failed = false;
        if let Some(player) = self.player.as_mut() {
            let snap = player.poll();
            if snap.duration_secs.is_finite() && snap.duration_secs > 0.0 {
                self.duration_secs = snap.duration_secs;
            }
            if !self.scrubbing && snap.current_secs.is_finite() {
                self.current_secs = snap.current_secs;
            }
            if snap.status == InlineVideoPlayerStatus::Failed {
                player_failed = true;
            } else {
                if snap.frame_updated && !snap.is_playing && !self.scrubbing {
                    self.pending_frame_polls = 0;
                } else if self.pending_frame_polls > 0 {
                    self.pending_frame_polls = self.pending_frame_polls.saturating_sub(1);
                }
                if !snap.is_playing && !self.scrubbing {
                    clear_active_inline_video_if_matches(cx.entity_id(), cx);
                }
                let needs_raf = snap.status == InlineVideoPlayerStatus::Loading
                    || snap.is_playing
                    || self.scrubbing
                    || self.pending_frame_polls > 0;
                if needs_raf {
                    window.request_animation_frame();
                }
            }
        }
        if player_failed {
            self.player = None;
            clear_active_inline_video_if_matches(cx.entity_id(), cx);
        }

        let is_playing = self.is_playing();
        let is_muted = self.player.as_ref().is_some_and(|p| p.is_muted());
        let is_loading = matches!(self.probe_state, ProbeState::Loading);
        let show_controls = !is_playing || self.hovered || self.scrubbing;

        let current_secs = if self.scrubbing {
            self.scrub_target_secs
        } else {
            self.current_secs
        };
        let duration_secs = self.duration_secs;
        let progress = if duration_secs > 0.0 {
            (current_secs / duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let poster_img = match &self.probe_state {
            ProbeState::Ready(p) => p.poster.clone(),
            ProbeState::Loading | ProbeState::Failed => None,
        };
        let live_frame = self.player.as_ref().and_then(|p| p.render_frame());

        let video_layer: AnyElement = if let Some(frame_el) = live_frame {
            frame_el
        } else if let Some(poster) = poster_img {
            img(poster)
                .id(("inline-video-poster", self.slot_id))
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else {
            let fallback_label: SharedString = if is_loading {
                SharedString::new_static("Loading video…")
            } else {
                self.label.clone()
            };
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.surface)
                .text_xs()
                .text_color(theme.muted)
                .child(fallback_label)
                .into_any_element()
        };

        let time_label = if disp_w >= 230.0 {
            format!(
                "{} / {}",
                format_inline_video_time(current_secs, duration_secs),
                format_inline_video_time(duration_secs, duration_secs)
            )
        } else {
            format_inline_video_time(current_secs, duration_secs)
        };
        let show_mute_btn = disp_w >= 165.0;
        let show_expand_btn = disp_w >= 130.0;
        let show_top_filename = self.hovered && disp_w >= 150.0;

        let scrubber_bounds = Rc::clone(&self.scrubber_bounds);
        let scrubber_bounds_hover = Rc::clone(&self.scrubber_bounds);
        let hover_frac = self.scrubber_hover_frac;
        let is_scrubbing = self.scrubbing;
        let debug_tag = self.debug_tag;
        let slot_id = self.slot_id;
        let label_for_badge = self.label.clone();
        let tooltip_for_badge = self.tooltip_path.clone();

        let scrubber = div()
            .id(("inline-video-scrubber", slot_id))
            .debug_selector(move || format!("{debug_tag}-scrubber"))
            .relative()
            .flex_1()
            .min_w(px(32.))
            .h(px(18.))
            .px(px(5.))
            .mx(px(4.))
            .flex()
            .items_center()
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.begin_scrub(f32::from(ev.position.x), cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                if this.scrubbing {
                    cx.stop_propagation();
                    this.update_scrub(f32::from(ev.position.x), cx);
                } else {
                    let b = scrubber_bounds_hover.get();
                    let w = f32::from(b.size.width);
                    if w > 1.0 {
                        let frac = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / w)
                            .clamp(0.0, 1.0);
                        this.scrubber_hover_frac = Some(frac);
                        cx.notify();
                    }
                }
            }))
            .on_hover(cx.listener(|this, &hovered, _, cx| {
                if !hovered && this.scrubber_hover_frac.is_some() {
                    this.scrubber_hover_frac = None;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(if is_scrubbing || hover_frac.is_some() {
                        4.5
                    } else {
                        3.0
                    }))
                    .rounded_full()
                    .bg(rgba(0xFFFFFF42))
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                scrubber_bounds.set(bounds);
                            },
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .when_some(hover_frac, |track, hf| {
                        track.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .w(gpui::relative(hf))
                                .rounded_full()
                                .bg(rgba(0xFFFFFF40)),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(gpui::relative(progress))
                            .rounded_full()
                            .bg(rgb(0xFFFFFF)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(if is_scrubbing || hover_frac.is_some() {
                                -3.25
                            } else {
                                -3.5
                            }))
                            .left(gpui::relative(progress))
                            .ml(px(-5.))
                            .w(px(10.))
                            .h(px(10.))
                            .rounded_full()
                            .bg(rgb(0xFFFFFF))
                            .shadow_sm(),
                    ),
            );

        let aspect = (disp_w / disp_h.max(1.0)).max(0.01);
        div()
            .id(("inline-video-card", slot_id))
            .debug_selector(move || debug_tag.to_string())
            .relative()
            .w(px(disp_w))
            .max_w_full()
            .aspect_ratio(aspect)
            .overflow_hidden()
            .bg(rgb(0x000000))
            .cursor(CursorStyle::PointingHand)
            .on_hover(cx.listener(|this, &hovered, _, cx| {
                if this.hovered != hovered {
                    this.hovered = hovered;
                    if !hovered {
                        this.scrubber_hover_frac = None;
                    }
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.scrubbing {
                    cx.stop_propagation();
                    this.update_scrub(f32::from(ev.position.x), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.scrubbing {
                        cx.stop_propagation();
                        this.finish_scrub(cx);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.scrubbing {
                        cx.stop_propagation();
                        this.finish_scrub(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if ev.modifiers.shift {
                        return;
                    }
                    cx.stop_propagation();
                    if ev.click_count >= 2 {
                        this.open_fullscreen(cx);
                    } else {
                        this.toggle_play_pause(cx);
                    }
                }),
            )
            .when(self.zoomable, |d| {
                d.on_pinch(cx.listener(|_, ev: &PinchEvent, _, cx| {
                    if let Some(factor) = inline_zoom_factor_from_pinch(ev) {
                        cx.stop_propagation();
                        cx.emit(InlineVideoEvent::ZoomBy {
                            factor,
                            snap_threshold: INLINE_ZOOM_SNAP_GESTURE,
                        });
                    }
                }))
                .on_scroll(cx.listener(|_, ev: &ScrollEvent, _, cx| {
                    if let Some(factor) = inline_zoom_factor_from_scroll(ev) {
                        cx.stop_propagation();
                        cx.emit(InlineVideoEvent::ZoomBy {
                            factor,
                            snap_threshold: INLINE_ZOOM_SNAP_GESTURE,
                        });
                    }
                }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(InlineVideoEvent::ContextMenuRequested {
                        anchor: ev.position,
                    });
                }),
            )
            .child(video_layer)
            .when(show_top_filename, |d| {
                let badge = div()
                    .id(("inline-video-title", slot_id))
                    .absolute()
                    .top(px(6.))
                    .left(px(6.))
                    .max_w(px(
                        (disp_w - if self.removable { 38.0 } else { 16.0 }).max(48.0)
                    ))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(rgba(0x00000099))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgba(0xFFFFFFE8))
                    .whitespace_nowrap()
                    .truncate()
                    .when_some(tooltip_for_badge, |b, tip| {
                        b.tooltip(move |_, cx| HeaderTooltip::new(tip.clone(), cx))
                    })
                    .child(label_for_badge);
                d.child(badge)
            })
            .when(!is_playing && !is_scrubbing && !is_loading, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .id(("inline-video-center-play", slot_id))
                                .debug_selector(move || format!("{debug_tag}-play"))
                                .w(px(44.))
                                .h(px(44.))
                                .rounded_full()
                                .bg(rgba(0x00000099))
                                .border_1()
                                .border_color(rgba(0xFFFFFF33))
                                .hover(|s| s.bg(rgba(0x000000CC)))
                                .shadow_md()
                                .cursor(CursorStyle::PointingHand)
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                        if ev.modifiers.shift {
                                            return;
                                        }
                                        cx.stop_propagation();
                                        this.play(cx);
                                    }),
                                )
                                .child(
                                    svg()
                                        .data(PLAY_SVG)
                                        .size(px(18.))
                                        .ml(px(2.))
                                        .text_color(rgb(0xFFFFFF)),
                                ),
                        ),
                )
            })
            .when(show_controls && !is_loading, |d| {
                d.child(
                    div()
                        .id(("inline-video-controls", slot_id))
                        .debug_selector(move || format!("{debug_tag}-controls"))
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(30.))
                        .px(px(8.))
                        .bg(rgba(0x000000B0))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .id(("inline-video-toggle", slot_id))
                                .debug_selector(move || format!("{debug_tag}-toggle"))
                                .w(px(20.))
                                .h(px(20.))
                                .rounded(px(4.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(rgba(0xFFFFFF24)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_play_pause(cx);
                                }))
                                .child(
                                    svg()
                                        .data(if is_playing { PAUSE_SVG } else { PLAY_SVG })
                                        .size(px(12.))
                                        .text_color(rgb(0xFFFFFF)),
                                ),
                        )
                        .child(scrubber)
                        .child(
                            div()
                                .flex_shrink_0()
                                .font(aera_ui::monospace_font())
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgba(0xFFFFFFE6))
                                .whitespace_nowrap()
                                .child(time_label),
                        )
                        .when(show_mute_btn, |bar| {
                            bar.child(
                                div()
                                    .id(("inline-video-mute", slot_id))
                                    .debug_selector(move || format!("{debug_tag}-mute"))
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(4.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(rgba(0xFFFFFF24)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_muted(cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(if is_muted {
                                                VOLUME_OFF_SVG
                                            } else {
                                                VOLUME_ON_SVG
                                            })
                                            .size(px(12.5))
                                            .text_color(rgb(0xFFFFFF)),
                                    ),
                            )
                        })
                        .when(show_expand_btn, |bar| {
                            bar.child(
                                div()
                                    .id(("inline-video-expand", slot_id))
                                    .debug_selector(move || format!("{debug_tag}-expand"))
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(4.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(rgba(0xFFFFFF24)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_fullscreen(cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(EXPAND_SVG)
                                            .size(px(12.))
                                            .text_color(rgb(0xFFFFFF)),
                                    ),
                            )
                        }),
                )
            })
            .when(self.zoomable && !is_loading && disp_w >= 84.0, |d| {
                let pct = (clamped_zoom * 100.0).round() as u32;
                let hover_btn = rgba(0xFFFFFF26);
                let disabled_fg = rgba(0xFFFFFF59);
                let fg = rgb(0xFFFFFF);
                let show_pill = self.show_zoom_pill || self.hovered;

                let pill = div()
                    .id(("inline-video-zoom-pill", slot_id))
                    .debug_selector(move || format!("{debug_tag}-zoom-pill"))
                    .block_mouse_except_scroll()
                    .absolute()
                    .bottom(px(36.))
                    .right(px(6.))
                    .h(px(22.))
                    .px(px(2.))
                    .rounded(px(6.))
                    .bg(theme.overlay_scrim)
                    .cursor(CursorStyle::Arrow)
                    .items_center()
                    .gap(px(1.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation());

                let pill = if show_pill {
                    pill.flex().opacity(1.0)
                } else {
                    pill.flex().opacity(0.0).hover(|s| s.opacity(1.0))
                };

                d.child(
                    pill.child(
                        div()
                            .id(("inline-video-zoom-out", slot_id))
                            .debug_selector(move || format!("{debug_tag}-zoom-out"))
                            .w(px(18.))
                            .h(px(18.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if can_zoom_out { fg } else { disabled_fg })
                            .when(can_zoom_out, |btn| {
                                btn.cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(hover_btn))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(InlineVideoEvent::ZoomBy {
                                            factor: 1.0 / INLINE_ZOOM_STEP,
                                            snap_threshold: INLINE_ZOOM_SNAP_CLICK,
                                        });
                                    }))
                            })
                            .child("−"),
                    )
                    .child(
                        div()
                            .id(("inline-video-zoom-reset", slot_id))
                            .debug_selector(move || format!("{debug_tag}-zoom-reset"))
                            .h(px(18.))
                            .px(px(4.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .cursor(CursorStyle::PointingHand)
                            .hover(move |s| s.bg(hover_btn))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(InlineVideoEvent::ResetZoom);
                            }))
                            .child(format!("{pct}%")),
                    )
                    .child(
                        div()
                            .id(("inline-video-zoom-in", slot_id))
                            .debug_selector(move || format!("{debug_tag}-zoom-in"))
                            .w(px(18.))
                            .h(px(18.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if can_zoom_in { fg } else { disabled_fg })
                            .when(can_zoom_in, |btn| {
                                btn.cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(hover_btn))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(InlineVideoEvent::ZoomBy {
                                            factor: INLINE_ZOOM_STEP,
                                            snap_threshold: INLINE_ZOOM_SNAP_CLICK,
                                        });
                                    }))
                            })
                            .child("+"),
                    ),
                )
            })
            .when(self.selected, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(theme.selection_bg)
                        .border_2()
                        .border_color(theme.accent),
                )
            })
            .when(self.removable, |d| {
                d.child(
                    div()
                        .id(("prompt-video-rm", slot_id))
                        .block_mouse_except_scroll()
                        .debug_selector(|| "prompt-file-rm".to_string())
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .w(px(18.))
                        .h(px(18.))
                        .rounded_full()
                        .bg(theme.overlay_scrim)
                        .hover(|s| s.bg(theme.danger))
                        .cursor(CursorStyle::PointingHand)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .text_color(rgb(0xFFFFFF))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.pause(cx);
                            cx.emit(InlineVideoEvent::RemoveRequested);
                        }))
                        .child("×"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_inline_video_size_preserves_aspect_and_clamps_to_avail_width() {
        assert_eq!(
            scaled_inline_video_size(1920, 1080, 1.0, None),
            (440.0, 248.0)
        );
        assert_eq!(
            scaled_inline_video_size(1080, 1920, 1.0, None),
            (158.0, 280.0)
        );
        assert_eq!(
            scaled_inline_video_size(320, 240, 1.0, None),
            (320.0, 240.0)
        );
        assert_eq!(
            scaled_inline_video_size(1920, 1080, 1.0, Some(220.0)),
            (220.0, 124.0)
        );
        assert_eq!(
            scaled_inline_video_size(1920, 1080, 1.0, Some(f32::NAN)),
            (440.0, 248.0)
        );
        let (zw, zh) = scaled_inline_video_size(1920, 1080, 1.5, Some(800.0));
        assert!((zw - 660.0).abs() < 1.0);
        assert!((zh - 372.0).abs() < 1.0);
    }

    #[test]
    fn format_inline_video_time_handles_short_long_and_invalid_values() {
        assert_eq!(format_inline_video_time(0.0, 5.0), "0:00");
        assert_eq!(format_inline_video_time(2.45, 5.0), "0:02");
        assert_eq!(format_inline_video_time(12.9, 65.0), "0:12");
        assert_eq!(format_inline_video_time(3661.0, 4000.0), "1:01:01");
        assert_eq!(format_inline_video_time(f64::NAN, 10.0), "0:00");
        assert_eq!(format_inline_video_time(-3.0, 10.0), "0:00");
    }

    #[test]
    fn scrub_fraction_clamps_and_guards_non_finite() {
        assert!((scrub_fraction_from_x(150.0, 100.0, 200.0) - 0.25).abs() < 1e-6);
        assert!((scrub_fraction_from_x(50.0, 100.0, 200.0) - 0.0).abs() < 1e-6);
        assert!((scrub_fraction_from_x(400.0, 100.0, 200.0) - 1.0).abs() < 1e-6);
        assert!((scrub_fraction_from_x(f32::NAN, 100.0, 200.0) - 0.0).abs() < 1e-6);
        assert!((scrub_fraction_from_x(150.0, 100.0, 0.0) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn poster_cache_evicts_oldest_entries_beyond_cap() {
        let mut cache = InlineVideoPosterCache::default();
        for i in 0..(MAX_CACHED_VIDEO_POSTERS + 5) {
            let p = PathBuf::from(format!("/tmp/clip_{i}.mov"));
            let _ = cache.insert(p, None, CachedPosterEntryState::Failed);
        }
        assert_eq!(cache.entries.len(), MAX_CACHED_VIDEO_POSTERS);
        assert!(cache.get(Path::new("/tmp/clip_0.mov"), None).is_none());
        assert!(
            cache
                .get(
                    Path::new(&format!("/tmp/clip_{}.mov", MAX_CACHED_VIDEO_POSTERS + 4)),
                    None
                )
                .is_some()
        );
    }
}
