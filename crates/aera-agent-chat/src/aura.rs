//! Multi-color glowing aura around the active working agent avatar.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, Corners, Element, ElementId, EntityId,
    GlobalElementId, InspectorElementId, LayoutId, Pixels, RenderImage, SharedString, Window,
    WindowId, canvas, div, prelude::*, px,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

use crate::theme::ChatTheme;

/// Visual motion style for the compact standalone aura orb indicator.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AuraStyle {
    /// Four organically orbiting Gaussian plasma lobes with a soft outer halo.
    #[default]
    Plasma,
    /// Calm concentric breathing halos pulsing smoothly in and out.
    Pulse,
    /// Energetic high-speed vortex of tight comet lobes around a bright core.
    Swirl,
    /// Dreamy wide ambient wisps drifting slowly across a soft cloud.
    Nebula,
}

impl AuraStyle {
    pub const ALL: [Self; 4] = [Self::Plasma, Self::Pulse, Self::Swirl, Self::Nebula];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Plasma => "Plasma",
            Self::Pulse => "Pulse",
            Self::Swirl => "Swirl",
            Self::Nebula => "Nebula",
        }
    }
}

/// Appear and disappear transition effect for the compact standalone aura orb indicator.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AuraTransition {
    /// Lobes bloom into mist and six stardust particles scatter outward (converge on appear).
    #[default]
    #[serde(alias = "dust")]
    Disperse,
    /// Minimal clean opacity fade with subtle scale.
    Fade,
    /// Crisp spring overshoot scale on appear and snappy shrink on hide.
    Pop,
    /// Expanding luminous ring pulse bursts outward on hide (contracts on appear).
    #[serde(alias = "ring")]
    Shockwave,
}

impl AuraTransition {
    pub const ALL: [Self; 4] = [Self::Disperse, Self::Fade, Self::Pop, Self::Shockwave];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disperse => "Dust",
            Self::Fade => "Fade",
            Self::Pop => "Pop",
            Self::Shockwave => "Ring",
        }
    }
}

/// Target frame-rate cap for compact aura orb animations.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AuraFps {
    /// Caps aura redraws to 15 fps via a coalesced window timer.
    #[default]
    #[serde(alias = "15")]
    Fps15,
    /// Caps aura redraws to 30 fps via a coalesced window timer.
    #[serde(alias = "30")]
    Fps30,
    /// Caps aura redraws to 60 fps via a coalesced window timer.
    #[serde(alias = "60")]
    Fps60,
    /// Uses native display refresh rate (`request_animation_frame`).
    #[serde(alias = "unlimited", alias = "native")]
    Unlim,
}

impl AuraFps {
    pub const ALL: [Self; 4] = [Self::Fps15, Self::Fps30, Self::Fps60, Self::Unlim];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fps15 => "15",
            Self::Fps30 => "30",
            Self::Fps60 => "60",
            Self::Unlim => "Unlim",
        }
    }

    #[must_use]
    pub const fn frame_interval(self) -> Option<Duration> {
        match self {
            Self::Fps15 => Some(Duration::from_nanos(66_666_667)),
            Self::Fps30 => Some(Duration::from_nanos(33_333_333)),
            Self::Fps60 => Some(Duration::from_nanos(16_666_667)),
            Self::Unlim => None,
        }
    }
}

static GLOBAL_AURA_FPS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Updates the global frame-rate cap used by avatar aura rings in chat and projects panels.
pub fn set_aura_fps(fps: AuraFps) {
    let code = match fps {
        AuraFps::Fps15 => 0,
        AuraFps::Fps30 => 1,
        AuraFps::Fps60 => 2,
        AuraFps::Unlim => 3,
    };
    GLOBAL_AURA_FPS.store(code, std::sync::atomic::Ordering::Relaxed);
}

/// Returns the current global frame-rate cap for avatar aura rings.
#[must_use]
pub fn current_aura_fps() -> AuraFps {
    match GLOBAL_AURA_FPS.load(std::sync::atomic::Ordering::Relaxed) {
        0 => AuraFps::Fps15,
        1 => AuraFps::Fps30,
        2 => AuraFps::Fps60,
        _ => AuraFps::Unlim,
    }
}

struct AuraFpsClock {
    scheduled: HashMap<WindowId, (Instant, SmallVec<[EntityId; 4]>)>,
}

impl gpui::Global for AuraFpsClock {}

fn schedule_aura_fps_tick(window: &mut Window, cx: &mut App, interval: Duration) {
    let now = cx.background_executor().now();
    let target_at = now.checked_add(interval).unwrap_or(now);
    let view = window.current_view();
    let window_id = window.window_handle().window_id();
    if cx.try_global::<AuraFpsClock>().is_none() {
        cx.set_global(AuraFpsClock {
            scheduled: HashMap::new(),
        });
    }
    let should_spawn = cx.update_global::<AuraFpsClock, _>(|clock, _| {
        if clock.scheduled.len() > 16 {
            let stale_cutoff = now.checked_sub(interval.saturating_mul(4));
            if let Some(cutoff) = stale_cutoff {
                clock.scheduled.retain(|_, (t, _)| *t >= cutoff);
            }
        }
        match clock.scheduled.entry(window_id) {
            Entry::Occupied(mut entry) => {
                let (existing_target, views) = entry.get_mut();
                if !views.contains(&view) {
                    views.push(view);
                }
                let stale_after = existing_target
                    .checked_add(interval.saturating_mul(2))
                    .unwrap_or(*existing_target);
                if target_at < *existing_target || now >= stale_after {
                    *existing_target = target_at;
                    true
                } else {
                    false
                }
            }
            Entry::Vacant(entry) => {
                let mut views = SmallVec::new();
                views.push(view);
                entry.insert((target_at, views));
                true
            }
        }
    });
    if should_spawn {
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(interval).await;
                let _ = cx.update(|_, cx| {
                    let views = if cx.try_global::<AuraFpsClock>().is_some() {
                        cx.update_global::<AuraFpsClock, _>(|clock, _| {
                            if let Entry::Occupied(entry) = clock.scheduled.entry(window_id)
                                && entry.get().0 == target_at
                            {
                                Some(entry.remove().1)
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    if let Some(views) = views {
                        for view in views {
                            cx.notify(view);
                        }
                    }
                });
            })
            .detach();
    }
}

const TEX_SIZE: u32 = 96;
const BLOB_TEX_SIZE: u32 = 48;
const BLOB_OPACITY_LEVELS: u8 = 12;
const BLOB_CACHE_CAPACITY: usize = 128;
const ORB_APPEAR_DURATION_SECS: f64 = 0.48;
const ORB_DISPERSE_DURATION_SECS: f64 = 0.56;
const ORB_STATE_CACHE_CAP: usize = 256;
const FRAME_COUNT: usize = 60;
const PEAK_RADIUS: f32 = 0.56;
pub const AURA_BREATHE_DURATION_MS: u64 = 2400;
const SYNCED_TICK_STEP_US: u64 = 83_333;
const MIN_COALESCE_WAIT_US: u64 = 12_000;
const AURA_CACHE_CAPACITY: usize = 16;

const PRIMARY_ROTATE_DURATION_MS: u64 = 3000;
const SECONDARY_ROTATE_DURATION_MS: u64 = 4700;
/// LCM(3000, 4700, 2400) ms = `564_000` ms (188, 120, and 235 cycles) so all three
/// aura phases loop seamlessly in a single animation.
const AURA_COMBINED_CYCLE_MS: u64 = 564_000;
const PRIMARY_CYCLES_PER_LOOP: f32 =
    AURA_COMBINED_CYCLE_MS as f32 / PRIMARY_ROTATE_DURATION_MS as f32;
const SECONDARY_CYCLES_PER_LOOP: f32 =
    AURA_COMBINED_CYCLE_MS as f32 / SECONDARY_ROTATE_DURATION_MS as f32;
const BREATHE_CYCLES_PER_LOOP: f32 =
    AURA_COMBINED_CYCLE_MS as f32 / AURA_BREATHE_DURATION_MS as f32;

struct ScheduledWindowTick {
    tick: u64,
    views: SmallVec<[EntityId; 4]>,
}

struct SyncedPulseClock {
    epoch: Instant,
    scheduled_ticks: HashMap<WindowId, ScheduledWindowTick>,
}

impl gpui::Global for SyncedPulseClock {}

/// Returns the current phase `[0.0, 1.0)` on the shared 12 fps pulse clock for `period`
/// and schedules the next coalesced window tick for `window.current_view()`.
///
/// Returns `0.0` without scheduling a tick when `cx.reduce_motion()` is enabled.
#[must_use]
pub fn next_synced_pulse_delta(window: &mut Window, cx: &mut App, period: Duration) -> f32 {
    let now = cx.background_executor().now();
    let epoch = if let Some(clock) = cx.try_global::<SyncedPulseClock>() {
        clock.epoch
    } else {
        cx.set_global(SyncedPulseClock {
            epoch: now,
            scheduled_ticks: HashMap::new(),
        });
        now
    };

    if cx.reduce_motion() {
        return 0.0;
    }

    let elapsed = now.saturating_duration_since(epoch);
    let elapsed_us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
    let period_us = u64::try_from(period.as_micros()).unwrap_or(u64::MAX).max(1);
    let delta = ((elapsed_us % period_us) as f64 / period_us as f64) as f32;

    let current_tick = elapsed_us / SYNCED_TICK_STEP_US;
    let mut next_tick = current_tick.saturating_add(1);
    let mut wait_us = next_tick
        .saturating_mul(SYNCED_TICK_STEP_US)
        .saturating_sub(elapsed_us);
    if wait_us < MIN_COALESCE_WAIT_US {
        next_tick = next_tick.saturating_add(1);
        wait_us = next_tick
            .saturating_mul(SYNCED_TICK_STEP_US)
            .saturating_sub(elapsed_us);
    }

    let view = window.current_view();
    let window_id = window.window_handle().window_id();
    let should_schedule = cx.update_global::<SyncedPulseClock, _>(|clock, _| {
        if clock.scheduled_ticks.len() > 64 {
            clock
                .scheduled_ticks
                .retain(|_, entry| entry.tick >= current_tick);
        }
        match clock.scheduled_ticks.entry(window_id) {
            Entry::Occupied(mut entry) => {
                let scheduled = entry.get_mut();
                if !scheduled.views.contains(&view) {
                    scheduled.views.push(view);
                }
                if scheduled.tick >= next_tick {
                    false
                } else {
                    scheduled.tick = next_tick;
                    true
                }
            }
            Entry::Vacant(entry) => {
                let mut views = SmallVec::new();
                views.push(view);
                entry.insert(ScheduledWindowTick {
                    tick: next_tick,
                    views,
                });
                true
            }
        }
    });

    if should_schedule {
        window
            .spawn(cx, async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_micros(wait_us))
                    .await;
                let _ = cx.update(|_, cx| {
                    let views = if cx.try_global::<SyncedPulseClock>().is_some() {
                        cx.update_global::<SyncedPulseClock, _>(|clock, _| {
                            if let Entry::Occupied(entry) = clock.scheduled_ticks.entry(window_id)
                                && entry.get().tick == next_tick
                            {
                                Some(entry.remove().views)
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    if let Some(views) = views {
                        for view in views {
                            cx.notify(view);
                        }
                    }
                });
            })
            .detach();
    }

    delta
}

/// Element driving an animation phase-locked to the shared 12 fps ticker
/// so concurrent pulsing/aura indicators coalesce into a single window redraw.
pub struct SyncedPulseElement<E> {
    id: ElementId,
    element: Option<E>,
    period: Duration,
    animator: Option<Box<dyn FnOnce(E, f32) -> E + 'static>>,
}

impl<E> std::fmt::Debug for SyncedPulseElement<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncedPulseElement")
            .field("id", &self.id)
            .field("period", &self.period)
            .finish_non_exhaustive()
    }
}

impl<E: IntoElement + 'static> Element for SyncedPulseElement<E> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let delta = next_synced_pulse_delta(window, cx, self.period);
        let element = self.element.take().expect("should only be called once");
        let animator = self.animator.take().expect("should only be called once");
        let mut inner = animator(element, delta).into_any_element();
        (inner.request_layout(window, cx), inner)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

pub(crate) fn synced_pulse_element<E: IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
    period: Duration,
    animator: impl FnOnce(E, f32) -> E + 'static,
) -> SyncedPulseElement<E> {
    SyncedPulseElement {
        id: id.into(),
        element: Some(element),
        period,
        animator: Some(Box::new(animator)),
    }
}

/// Padding outside the avatar on each side for the glowing aura ring.
pub fn aura_padding(avatar_size: f32) -> f32 {
    (avatar_size * 0.30).ceil().clamp(6.0, 9.0)
}

fn radial_alpha(r_norm: f32) -> f32 {
    if r_norm >= 1.0 {
        0.0
    } else if r_norm < PEAK_RADIUS {
        let t = r_norm / PEAK_RADIUS;
        0.06 + 0.94 * t.powf(2.5)
    } else {
        let u = (r_norm - PEAK_RADIUS) / (1.0 - PEAK_RADIUS);
        (u * FRAC_PI_2).cos().powf(2.2)
    }
}

fn gaussian_blob_alpha(r_norm: f32) -> f32 {
    if r_norm >= 1.0 {
        0.0
    } else {
        let t = 1.0 - r_norm * r_norm;
        t * t * t
    }
}

fn blob_alpha_lut() -> &'static [u8] {
    static LUT: std::sync::LazyLock<Box<[u8]>> = std::sync::LazyLock::new(|| {
        let size = BLOB_TEX_SIZE as usize;
        let half = size as f32 * 0.5;
        let mut lut = Vec::with_capacity(size * size);
        for y in 0..size {
            let ny = (y as f32 + 0.5) / half - 1.0;
            for x in 0..size {
                let nx = (x as f32 + 0.5) / half - 1.0;
                let dist = (nx * nx + ny * ny).sqrt();
                lut.push((gaussian_blob_alpha(dist).clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        lut.into_boxed_slice()
    });
    &LUT
}

fn quantize_blob_opacity(opacity: f32) -> u8 {
    let safe = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let steps = f32::from(BLOB_OPACITY_LEVELS - 1);
    ((safe * steps).round() as u8).min(BLOB_OPACITY_LEVELS - 1)
}

fn build_blob_frame(color: [f32; 3], op_level: u8) -> Arc<RenderImage> {
    let size = BLOB_TEX_SIZE as usize;
    let lut = blob_alpha_lut();
    let b = (color[2].clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color[1].clamp(0.0, 1.0) * 255.0).round() as u8;
    let r = (color[0].clamp(0.0, 1.0) * 255.0).round() as u8;
    let op_u16 = (u16::from(op_level) * 255) / u16::from(BLOB_OPACITY_LEVELS - 1);
    let mut buf = vec![0u8; size * size * 4];
    for (i, &lut_a) in lut.iter().enumerate() {
        let a_u8 = ((u16::from(lut_a) * op_u16) / 255) as u8;
        if a_u8 == 0 {
            continue;
        }
        let off = i * 4;
        // GPUI RenderImage stores pixels in BGRA order.
        buf[off] = b;
        buf[off + 1] = g;
        buf[off + 2] = r;
        buf[off + 3] = a_u8;
    }
    let img = RgbaImage::from_raw(BLOB_TEX_SIZE, BLOB_TEX_SIZE, buf)
        .expect("blob frame buffer dimensions match BLOB_TEX_SIZE");
    let mut frames: SmallVec<[Frame; 1]> = SmallVec::with_capacity(1);
    frames.push(Frame::new(img));
    Arc::new(RenderImage::new(frames))
}

type BlobCacheKey = ([u8; 3], u8);

fn cached_blob_image(color: [f32; 3], opacity: f32, cx: &mut App) -> Arc<RenderImage> {
    struct BlobCache {
        stamp: u64,
        entries: HashMap<BlobCacheKey, (u64, Arc<RenderImage>)>,
    }
    thread_local! {
        static BLOB_CACHE: RefCell<BlobCache> = RefCell::new(BlobCache {
            stamp: 0,
            entries: HashMap::new(),
        });
    }
    let op_level = quantize_blob_opacity(opacity);
    let key: BlobCacheKey = (
        [
            (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        ],
        op_level,
    );
    if let Some(existing) = BLOB_CACHE.with(|cache| {
        let mut guard = cache.borrow_mut();
        let next_stamp = guard.stamp.wrapping_add(1);
        guard.stamp = next_stamp;
        guard.entries.get_mut(&key).map(|(stamp, img)| {
            *stamp = next_stamp;
            img.clone()
        })
    }) {
        return existing;
    }
    let built = build_blob_frame(color, op_level);
    let (img, evicted) = BLOB_CACHE.with(|cache| {
        let mut guard = cache.borrow_mut();
        if let Some((_, existing)) = guard.entries.get(&key) {
            return (existing.clone(), None);
        }
        let evicted = if guard.entries.len() >= BLOB_CACHE_CAPACITY
            && let Some(oldest_key) = guard
                .entries
                .iter()
                .min_by_key(|(_, (stamp, _))| *stamp)
                .map(|(k, _)| *k)
        {
            guard.entries.remove(&oldest_key).map(|(_, img)| img)
        } else {
            None
        };
        let next_stamp = guard.stamp.wrapping_add(1);
        guard.stamp = next_stamp;
        guard.entries.insert(key, (next_stamp, built.clone()));
        (built, evicted)
    });
    if let Some(evicted) = evicted {
        cx.drop_image(evicted, None);
    }
    img
}

fn sample_conic_rgb(colors: &[[f32; 3]; 4], t: f32) -> [f32; 3] {
    let wrapped = t.rem_euclid(1.0) * 4.0;
    let idx = (wrapped.floor() as usize) % 4;
    let next = (idx + 1) % 4;
    let frac = wrapped.fract();
    let c0 = colors[idx];
    let c1 = colors[next];
    [
        c0[0] + (c1[0] - c0[0]) * frac,
        c0[1] + (c1[1] - c0[1]) * frac,
        c0[2] + (c1[2] - c0[2]) * frac,
    ]
}

fn build_conic_frames(
    colors: &[[f32; 3]; 4],
    layer_opacity: f32,
    clockwise: bool,
) -> Arc<RenderImage> {
    let size = TEX_SIZE as usize;
    let half = size as f32 * 0.5;

    // Precompute per-pixel polar coordinates (normalized radius and angle in [0, 1)).
    let mut polar = Vec::with_capacity(size * size);
    for y in 0..size {
        let ny = (y as f32 + 0.5) / half - 1.0;
        for x in 0..size {
            let nx = (x as f32 + 0.5) / half - 1.0;
            let r = (nx * nx + ny * ny).sqrt();
            let alpha = (radial_alpha(r) * layer_opacity).clamp(0.0, 1.0);
            let angle_turns = ny.atan2(nx) / TAU;
            polar.push((angle_turns, (alpha * 255.0).round() as u8));
        }
    }

    let mut frames: SmallVec<[Frame; 1]> = SmallVec::with_capacity(FRAME_COUNT);
    for f in 0..FRAME_COUNT {
        let phase = f as f32 / FRAME_COUNT as f32;
        let offset = if clockwise { -phase } else { phase };

        let mut buf = vec![0u8; size * size * 4];
        for (i, &(angle_turns, a)) in polar.iter().enumerate() {
            if a == 0 {
                continue;
            }
            let rgb = sample_conic_rgb(colors, angle_turns + offset);
            let off = i * 4;
            // GPUI RenderImage stores pixels in BGRA order.
            buf[off] = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
            buf[off + 1] = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
            buf[off + 2] = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
            buf[off + 3] = a;
        }
        let img = RgbaImage::from_raw(TEX_SIZE, TEX_SIZE, buf)
            .expect("aura frame buffer dimensions match TEX_SIZE");
        frames.push(Frame::new(img));
    }

    Arc::new(RenderImage::new(frames))
}

type AuraCacheKey = ([[u8; 3]; 4], u8, bool);

fn quantize_colors(colors: &[[f32; 3]; 4]) -> [[u8; 3]; 4] {
    colors.map(|c| {
        [
            (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    })
}

fn cached_aura_image_with_evicted(
    colors: &[[f32; 3]; 4],
    layer_opacity: f32,
    clockwise: bool,
) -> (Arc<RenderImage>, Option<Arc<RenderImage>>) {
    thread_local! {
        static CACHE: RefCell<SmallVec<[(AuraCacheKey, Arc<RenderImage>); 4]>> =
            const { RefCell::new(SmallVec::new_const()) };
    }
    let safe_opacity = if layer_opacity.is_finite() {
        layer_opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let op_u8 = (safe_opacity * 255.0).round() as u8;
    let key: AuraCacheKey = (quantize_colors(colors), op_u8, clockwise);
    if let Some(existing) = CACHE.with(|cache| {
        let mut guard = cache.borrow_mut();
        if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
            let last = guard.len() - 1;
            if pos != last {
                guard[pos..].rotate_left(1);
            }
            Some(guard[last].1.clone())
        } else {
            None
        }
    }) {
        return (existing, None);
    }
    let built = build_conic_frames(colors, safe_opacity, clockwise);
    let evicted = CACHE.with(|cache| {
        let mut guard = cache.borrow_mut();
        if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
            let last = guard.len() - 1;
            if pos != last {
                guard[pos..].rotate_left(1);
            }
            return None;
        }
        let evicted = if guard.len() >= AURA_CACHE_CAPACITY {
            Some(guard.remove(0).1)
        } else {
            None
        };
        guard.push((key, built.clone()));
        evicted
    });
    (built, evicted)
}

#[cfg(test)]
fn cached_aura_image(
    colors: &[[f32; 3]; 4],
    layer_opacity: f32,
    clockwise: bool,
) -> Arc<RenderImage> {
    cached_aura_image_with_evicted(colors, layer_opacity, clockwise).0
}

fn cached_aura_image_for_cx(
    colors: &[[f32; 3]; 4],
    layer_opacity: f32,
    clockwise: bool,
    cx: &mut App,
) -> Arc<RenderImage> {
    let (img, evicted) = cached_aura_image_with_evicted(colors, layer_opacity, clockwise);
    if let Some(evicted) = evicted {
        cx.drop_image(evicted, None);
    }
    img
}

fn scaled_bounds(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let cx = bounds.origin.x + bounds.size.width * 0.5;
    let cy = bounds.origin.y + bounds.size.height * 0.5;
    let w = bounds.size.width * scale;
    let h = bounds.size.height * scale;
    Bounds::new(
        gpui::Point::new(cx - w * 0.5, cy - h * 0.5),
        gpui::size(w, h),
    )
}

#[derive(Clone, Copy, Debug)]
struct AuraSample {
    primary_frame: usize,
    secondary_frame: usize,
    scale: f32,
    alpha: f32,
}

#[inline]
fn sample_aura_at(delta: f32) -> AuraSample {
    let d = if delta.is_finite() { delta } else { 0.0 };
    let primary_phase = (d * PRIMARY_CYCLES_PER_LOOP).rem_euclid(1.0);
    let secondary_phase = (d * SECONDARY_CYCLES_PER_LOOP).rem_euclid(1.0);
    let breathe_phase = (d * BREATHE_CYCLES_PER_LOOP).rem_euclid(1.0);

    let primary_frame = ((primary_phase * FRAME_COUNT as f32).floor() as usize) % FRAME_COUNT;
    let secondary_frame = ((secondary_phase * FRAME_COUNT as f32).floor() as usize) % FRAME_COUNT;

    // Matches `gpui::pulsating_between(0.0, 1.0)(breathe_phase)`.
    let s = (breathe_phase * TAU).sin();
    let t = f32::midpoint(f32::midpoint(s * s * s, s), 1.0);
    let scale = 0.86 + 0.19 * t;
    let alpha = 0.56 + 0.44 * t;

    AuraSample {
        primary_frame,
        secondary_frame,
        scale,
        alpha,
    }
}

#[derive(Clone, Copy, Debug)]
struct OrbTransitionState {
    active: bool,
    started_at: Option<Instant>,
    last_seen: Instant,
    from_energy: f32,
}

#[derive(Clone, Copy, Debug)]
struct OrbTransitionSample {
    energy: f32,
    disperse: f32,
    animating: bool,
}

fn eval_orb_transition(state: OrbTransitionState, now: Instant) -> (f32, f32, bool) {
    let Some(start) = state.started_at else {
        return (if state.active { 1.0 } else { 0.0 }, 0.0, state.active);
    };
    let elapsed = now.saturating_duration_since(start).as_secs_f64();
    let duration = if state.active {
        ORB_APPEAR_DURATION_SECS
    } else {
        ORB_DISPERSE_DURATION_SECS
    };
    let p_f64 = (elapsed / duration).clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation)]
    let p = p_f64 as f32;
    let inv = 1.0 - p;
    let eased = 1.0 - inv * inv * inv;
    if p >= 1.0 {
        return (if state.active { 1.0 } else { 0.0 }, 0.0, state.active);
    }
    if state.active {
        let energy = (state.from_energy + (1.0 - state.from_energy) * eased).clamp(0.0, 1.0);
        (energy, 1.0 - energy, true)
    } else {
        let energy = (state.from_energy * (1.0 - eased)).clamp(0.0, 1.0);
        (energy, eased, true)
    }
}

fn sample_orb_transition(
    key: u64,
    active: bool,
    now: Instant,
    reduce_motion: bool,
) -> OrbTransitionSample {
    thread_local! {
        static STATES: RefCell<HashMap<u64, OrbTransitionState>> =
            RefCell::new(HashMap::new());
    }
    STATES.with(|states| {
        let mut map = states.borrow_mut();
        if map.len() > ORB_STATE_CACHE_CAP {
            let cutoff = now.checked_sub(Duration::from_secs(60));
            if let Some(cutoff) = cutoff {
                map.retain(|_, s| s.last_seen >= cutoff || s.active || s.started_at.is_some());
            }
            if map.len() > ORB_STATE_CACHE_CAP {
                map.clear();
            }
        }
        if reduce_motion {
            map.insert(
                key,
                OrbTransitionState {
                    active,
                    started_at: None,
                    last_seen: now,
                    from_energy: if active { 1.0 } else { 0.0 },
                },
            );
            return OrbTransitionSample {
                energy: if active { 1.0 } else { 0.0 },
                disperse: 0.0,
                animating: false,
            };
        }
        let entry = map.entry(key).or_insert(OrbTransitionState {
            active,
            started_at: None,
            last_seen: now,
            from_energy: if active { 1.0 } else { 0.0 },
        });
        entry.last_seen = now;
        if entry.active != active {
            let (cur_energy, _, _) = eval_orb_transition(*entry, now);
            entry.active = active;
            entry.started_at = Some(now);
            entry.from_energy = cur_energy;
        }
        let (energy, disperse, animating) = eval_orb_transition(*entry, now);
        if entry.started_at.is_some() && !animating {
            entry.started_at = None;
            entry.from_energy = if active { 1.0 } else { 0.0 };
        } else if entry.started_at.is_some() && active && energy >= 0.999 {
            entry.started_at = None;
            entry.from_energy = 1.0;
        }
        OrbTransitionSample {
            energy,
            disperse,
            animating,
        }
    })
}

fn orb_state_key(id: &ElementId) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut h);
    h.finish()
}

struct AuraOrbElement {
    state_key: u64,
    diameter: f32,
    colors: [[f32; 3]; 4],
    is_dark: bool,
    active: bool,
    style: AuraStyle,
    transition: AuraTransition,
    fps: AuraFps,
}

impl AuraOrbElement {
    fn phase(t_secs: f64, period_secs: f64) -> f32 {
        let wrapped = (t_secs % period_secs) / period_secs;
        #[allow(clippy::cast_possible_truncation)]
        let p = wrapped as f32;
        if p.is_finite() {
            p.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

impl Element for AuraOrbElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let d = if self.diameter.is_finite() {
            self.diameter.max(4.0)
        } else {
            14.0
        };
        let style = gpui::Style {
            size: gpui::Size {
                width: px(d).into(),
                height: px(d).into(),
            },
            flex_shrink: 0.0,
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        static ORB_EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let mask = window.content_mask().bounds;
        if bounds.origin.x + bounds.size.width < mask.origin.x
            || bounds.origin.x > mask.origin.x + mask.size.width
            || bounds.origin.y + bounds.size.height < mask.origin.y
            || bounds.origin.y > mask.origin.y + mask.size.height
        {
            // Keep offscreen transition state synced (without scheduling ticks) so rows that
            // finish streaming offscreen do not replay stale disperse animations when scrolled in.
            let _ = sample_orb_transition(self.state_key, self.active, Instant::now(), true);
            return;
        }

        let reduce_motion = cx.reduce_motion();
        let now = Instant::now();
        let key = self.state_key;
        let transition = sample_orb_transition(key, self.active, now, reduce_motion);
        if transition.energy <= 0.004 && !transition.animating {
            return;
        }

        let t_secs = if reduce_motion {
            0.0
        } else {
            if transition.animating {
                if let Some(interval) = self.fps.frame_interval() {
                    schedule_aura_fps_tick(window, cx, interval);
                } else {
                    window.request_animation_frame();
                }
            }
            let epoch = *ORB_EPOCH.get_or_init(Instant::now);
            let secs = now.saturating_duration_since(epoch).as_secs_f64();
            if secs.is_finite() { secs } else { 0.0 }
        };

        let cx_pt = bounds.origin.x + bounds.size.width * 0.5;
        let cy_pt = bounds.origin.y + bounds.size.height * 0.5;
        let half = bounds.size.width.min(bounds.size.height) * 0.5;
        let energy = transition.energy;
        let disperse = transition.disperse;

        let (alpha_mul, orbit_spread, lobe_swell, global_scale) = match self.transition {
            AuraTransition::Disperse => (
                if self.active {
                    energy.powf(0.85)
                } else {
                    energy.powf(1.35)
                },
                if self.active {
                    1.0 + 1.35 * disperse
                } else {
                    1.0 + 2.15 * disperse
                },
                if self.active {
                    1.0 + 0.35 * disperse
                } else {
                    1.0 + 0.65 * disperse
                },
                1.0,
            ),
            AuraTransition::Fade => (energy, 1.0, 1.0, 0.86 + 0.14 * energy),
            AuraTransition::Pop => {
                let scale = if self.active && disperse > 0.001 {
                    // Subtle spring overshoot (0 -> ~1.18 -> 1.0) on appear.
                    let t = energy;
                    let inv = t - 1.0;
                    let s = 2.1;
                    (1.0 + (s + 1.0) * inv * inv * inv + s * inv * inv).max(0.0)
                } else {
                    energy.powf(0.85)
                };
                (energy.powf(0.75), 1.0, 1.0, scale)
            }
            AuraTransition::Shockwave => (
                energy.powf(1.1),
                1.0 + 0.45 * disperse,
                1.0 + 0.25 * disperse,
                0.78 + 0.22 * energy,
            ),
        };

        let breathe = 0.5 - 0.5 * (Self::phase(t_secs, 2.8) * TAU).cos();

        let paint_blob =
            |window: &mut Window, img: &Arc<RenderImage>, dx: f32, dy: f32, radius_scale: f32| {
                let r = half * radius_scale * global_scale;
                if r <= px(0.25) {
                    return;
                }
                let rect = Bounds::new(
                    gpui::Point::new(
                        cx_pt + half * dx * global_scale - r,
                        cy_pt + half * dy * global_scale - r,
                    ),
                    gpui::size(r * 2.0, r * 2.0),
                );
                let _ = window.paint_image(rect, rect, Corners::default(), img.clone(), 0, false);
            };

        match self.style {
            AuraStyle::Plasma => {
                // 1. Soft breathing outer aura halo.
                let halo_op = (if self.is_dark { 0.34 } else { 0.22 }) * alpha_mul;
                if halo_op > 0.005 {
                    let halo_a = cached_blob_image(self.colors[0], halo_op, cx);
                    let halo_b = cached_blob_image(self.colors[2], halo_op, cx);
                    let halo_ang = Self::phase(t_secs, 7.5) * TAU;
                    let halo_scale = (1.18 + 0.08 * breathe) * (1.0 + 0.45 * disperse);
                    paint_blob(
                        window,
                        &halo_a,
                        halo_ang.cos() * 0.14 * orbit_spread,
                        halo_ang.sin() * 0.14 * orbit_spread,
                        halo_scale,
                    );
                    paint_blob(
                        window,
                        &halo_b,
                        -halo_ang.cos() * 0.14 * orbit_spread,
                        -halo_ang.sin() * 0.14 * orbit_spread,
                        halo_scale * 0.96,
                    );
                }

                // 2. Smooth translucent core foundation for depth and contrast.
                let core_alpha = (if self.is_dark { 0.90 } else { 0.86 }) * energy * energy;
                if core_alpha > 0.01 {
                    let base_r = half * 0.64 * global_scale * (0.45 + 0.55 * energy.powf(0.75));
                    let base_tint = if self.is_dark { 0.45 } else { 0.80 };
                    let base_rgba = gpui::Rgba {
                        r: self.colors[0][0] * base_tint,
                        g: self.colors[0][1] * base_tint,
                        b: self.colors[0][2] * base_tint,
                        a: core_alpha,
                    };
                    window.paint_quad(gpui::quad(
                        Bounds::new(
                            gpui::Point::new(cx_pt - base_r, cy_pt - base_r),
                            gpui::size(base_r * 2.0, base_r * 2.0),
                        ),
                        Corners::all(base_r),
                        base_rgba,
                        gpui::Edges::default(),
                        gpui::Rgba::default(),
                        gpui::BorderStyle::default(),
                    ));
                }

                // 3. Four organically orbiting Gaussian plasma lobes (no center pinwheel seam).
                let lobe_op = (if self.is_dark { 0.92 } else { 0.84 }) * alpha_mul;
                let lobe_specs: [(usize, f64, f32, f32); 4] = [
                    (0, 3.2, 0.0, 1.0),
                    (1, 4.1, FRAC_PI_2, -1.0),
                    (2, 5.3, std::f32::consts::PI, 1.0),
                    (3, 6.7, 3.0 * FRAC_PI_2, -1.0),
                ];
                if lobe_op > 0.005 {
                    for (color_ix, period, offset, dir) in lobe_specs {
                        let img = cached_blob_image(self.colors[color_ix], lobe_op, cx);
                        let ang =
                            Self::phase(t_secs, period) * TAU * dir + offset + disperse * 0.9 * dir;
                        let wobble = (Self::phase(t_secs, period * 1.37) * TAU).sin();
                        let orbit = (0.24 + 0.06 * wobble) * orbit_spread;
                        let radius = (0.62 + 0.06 * wobble) * lobe_swell;
                        paint_blob(window, &img, ang.cos() * orbit, ang.sin() * orbit, radius);
                    }
                }

                // 4. Subtle top-left specular highlight for a luminous pearl finish.
                let shine_op = (if self.is_dark { 0.44 } else { 0.56 }) * alpha_mul * energy;
                if shine_op > 0.005 {
                    let shine_img = cached_blob_image([1.0, 1.0, 1.0], shine_op, cx);
                    paint_blob(
                        window,
                        &shine_img,
                        -0.15,
                        -0.17,
                        0.36 * (0.65 + 0.35 * energy),
                    );
                }
            }
            AuraStyle::Pulse => {
                // Concentric breathing halos with gentle color cross-drift.
                let p_slow = 0.5 - 0.5 * (Self::phase(t_secs, 2.2) * TAU).cos();
                let p_wave = Self::phase(t_secs, 2.2);
                let halo_op = (if self.is_dark { 0.46 } else { 0.32 }) * alpha_mul;
                if halo_op > 0.005 {
                    let outer =
                        cached_blob_image(self.colors[2], halo_op * (1.0 - p_wave * 0.55), cx);
                    paint_blob(
                        window,
                        &outer,
                        0.0,
                        0.0,
                        (0.95 + 0.52 * p_wave) * lobe_swell,
                    );
                }
                let mid_op = (if self.is_dark { 0.85 } else { 0.72 }) * alpha_mul;
                if mid_op > 0.005 {
                    let mid = cached_blob_image(self.colors[0], mid_op, cx);
                    paint_blob(window, &mid, 0.0, 0.0, (0.76 + 0.24 * p_slow) * lobe_swell);
                }
                let inner_op = (if self.is_dark { 0.88 } else { 0.80 }) * alpha_mul;
                if inner_op > 0.005 {
                    let inner =
                        cached_blob_image(self.colors[3], inner_op * (0.55 + 0.45 * p_slow), cx);
                    paint_blob(window, &inner, 0.0, 0.0, 0.48 + 0.14 * p_slow);
                }
                let shine_op = (if self.is_dark { 0.52 } else { 0.62 }) * alpha_mul * energy;
                if shine_op > 0.005 {
                    let shine = cached_blob_image([1.0, 1.0, 1.0], shine_op, cx);
                    paint_blob(window, &shine, 0.0, 0.0, 0.28 + 0.08 * p_slow);
                }
            }
            AuraStyle::Swirl => {
                // Fast tight vortex chasing in one direction around a luminous center.
                let halo_op = (if self.is_dark { 0.28 } else { 0.18 }) * alpha_mul;
                if halo_op > 0.005 {
                    let halo = cached_blob_image(self.colors[0], halo_op, cx);
                    paint_blob(window, &halo, 0.0, 0.0, 1.18 * lobe_swell);
                }
                let swirl_op = (if self.is_dark { 0.94 } else { 0.86 }) * alpha_mul;
                if swirl_op > 0.005 {
                    let base_ang = Self::phase(t_secs, 1.45) * TAU;
                    for i in 0_u8..4 {
                        let frac = f32::from(i) / 4.0;
                        let ang = base_ang + frac * TAU + disperse * 1.4;
                        let orbit = (0.36 + 0.06 * breathe) * orbit_spread;
                        let radius = (0.48 + 0.05 * breathe) * lobe_swell;
                        let img = cached_blob_image(self.colors[usize::from(i)], swirl_op, cx);
                        paint_blob(window, &img, ang.cos() * orbit, ang.sin() * orbit, radius);
                    }
                }
                let core_op = (if self.is_dark { 0.72 } else { 0.82 }) * alpha_mul * energy;
                if core_op > 0.005 {
                    let core = cached_blob_image([1.0, 1.0, 1.0], core_op, cx);
                    paint_blob(window, &core, 0.0, 0.0, 0.34);
                }
            }
            AuraStyle::Nebula => {
                // Wide dreamy counter-drifting wisps with airy layered glow.
                let wisp_specs: [(usize, f64, f32, f32, f32); 4] = [
                    (0, 6.2, 0.0, 1.0, 0.92),
                    (2, 8.1, 2.09, -1.0, 1.02),
                    (1, 7.4, 4.18, 1.0, 0.84),
                    (3, 9.6, 1.05, -1.0, 0.96),
                ];
                let wisp_op = (if self.is_dark { 0.56 } else { 0.44 }) * alpha_mul;
                if wisp_op > 0.005 {
                    for (color_ix, period, offset, dir, r_base) in wisp_specs {
                        let img = cached_blob_image(self.colors[color_ix], wisp_op, cx);
                        let ang = Self::phase(t_secs, period) * TAU * dir + offset;
                        let drift = (0.32
                            + 0.14 * (Self::phase(t_secs, period * 0.73) * TAU).sin())
                            * orbit_spread;
                        paint_blob(
                            window,
                            &img,
                            ang.cos() * drift,
                            ang.sin() * drift * 0.78,
                            r_base * lobe_swell,
                        );
                    }
                }
                let core_op = (if self.is_dark { 0.46 } else { 0.52 }) * alpha_mul * energy;
                if core_op > 0.005 {
                    let core = cached_blob_image([1.0, 1.0, 1.0], core_op, cx);
                    paint_blob(window, &core, 0.0, 0.0, 0.42 + 0.06 * breathe);
                }
            }
        }

        // Transition overlays: Disperse stardust particles or Shockwave expanding ring.
        if disperse > 0.02 {
            match self.transition {
                AuraTransition::Disperse => {
                    let base_seed = (key & 0xff) as f32 / 255.0;
                    let particle_fade = (1.0 - (disperse - 0.1).max(0.0) / 0.9).clamp(0.0, 1.0);
                    let p_op =
                        (if self.is_dark { 0.82 } else { 0.72 }) * particle_fade * particle_fade;
                    if p_op > 0.01 {
                        let p_imgs = [
                            cached_blob_image(self.colors[0], p_op, cx),
                            cached_blob_image(self.colors[1], p_op, cx),
                            cached_blob_image(self.colors[2], p_op, cx),
                            cached_blob_image(self.colors[3], p_op, cx),
                        ];
                        for i in 0_u8..6 {
                            let frac = f32::from(i) / 6.0;
                            let ang = (frac + base_seed * 0.45) * TAU + disperse * 0.55;
                            let dist = 0.28 + (1.05 + 0.35 * f32::from(i % 3)) * disperse;
                            let size_scale =
                                (0.20 + 0.08 * f32::from(i % 2)) * (1.0 - 0.45 * disperse);
                            let img = &p_imgs[usize::from(i) % 4];
                            paint_blob(window, img, ang.cos() * dist, ang.sin() * dist, size_scale);
                        }
                    }
                }
                AuraTransition::Shockwave => {
                    // Dual staggered glowing ripples + soft radial mist puff.
                    let puff_op =
                        (if self.is_dark { 0.36 } else { 0.24 }) * (1.0 - disperse).powf(1.5);
                    if puff_op > 0.01 {
                        let puff = cached_blob_image(self.colors[0], puff_op, cx);
                        paint_blob(window, &puff, 0.0, 0.0, 0.95 + 1.05 * disperse);
                    }
                    let ripples: [(usize, f32, f32, f32); 2] =
                        [(0, 0.0, 1.35, 1.0), (2, 0.18, 1.10, 0.72)];
                    for (color_ix, delay, spread, alpha_scale) in ripples {
                        let local = ((disperse - delay) / (1.0 - delay)).clamp(0.0, 1.0);
                        if local <= 0.0 || local >= 1.0 {
                            continue;
                        }
                        let inv = 1.0 - local;
                        let eased = 1.0 - inv * inv * inv;
                        let fade = inv.powf(1.55) * alpha_scale;
                        let ring_r = half * (0.42 + spread * eased);
                        let stroke = px((2.2 * (1.0 - 0.58 * eased)).clamp(0.6, 2.4));
                        let c = self.colors[color_ix];
                        let base_a = if self.is_dark { 0.85 } else { 0.72 };
                        let ring_rgba = gpui::Rgba {
                            r: c[0],
                            g: c[1],
                            b: c[2],
                            a: base_a * fade,
                        };
                        if ring_rgba.a > 0.01 {
                            window.paint_quad(gpui::quad(
                                Bounds::new(
                                    gpui::Point::new(cx_pt - ring_r, cy_pt - ring_r),
                                    gpui::size(ring_r * 2.0, ring_r * 2.0),
                                ),
                                Corners::all(ring_r),
                                gpui::transparent_black(),
                                gpui::Edges::all(stroke),
                                ring_rgba,
                                gpui::BorderStyle::default(),
                            ));
                        }
                    }
                }
                AuraTransition::Fade | AuraTransition::Pop => {}
            }
        }
    }
}

/// Renders a compact, silky-smooth animated plasma aura orb sized to `diameter` pixels.
///
/// Unlike [`render_agent_aura`], this element uses orbiting Gaussian color lobes at native
/// display refresh rate so there is no hollow center or conic pinwheel seam.
pub fn render_agent_aura_orb(
    id_prefix: impl Into<SharedString>,
    diameter: f32,
    theme: &ChatTheme,
) -> AnyElement {
    render_agent_aura_orb_with_state(id_prefix, diameter, true, theme)
}

/// Renders the compact plasma aura orb with smooth coalesce/disperse transitions when `active`
/// changes between `true` and `false`.
pub fn render_agent_aura_orb_with_state(
    id_prefix: impl Into<SharedString>,
    diameter: f32,
    active: bool,
    theme: &ChatTheme,
) -> AnyElement {
    let prefix = id_prefix.into();
    let key = orb_state_key(&ElementId::Name(prefix));
    render_agent_aura_orb_keyed(key, diameter, active, theme)
}

/// Zero-allocation variant of [`render_agent_aura_orb_with_state`] keyed directly by a `u64`
/// transition state identifier.
pub fn render_agent_aura_orb_keyed(
    state_key: u64,
    diameter: f32,
    active: bool,
    theme: &ChatTheme,
) -> AnyElement {
    render_agent_aura_orb_styled(
        state_key,
        diameter,
        active,
        AuraStyle::default(),
        AuraTransition::default(),
        AuraFps::default(),
        theme,
    )
}

struct AuraEmberElement {
    diameter: f32,
    color: [f32; 3],
    is_dark: bool,
}

impl Element for AuraEmberElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let d = if self.diameter.is_finite() {
            self.diameter.max(4.0)
        } else {
            14.0
        };
        let style = gpui::Style {
            size: gpui::Size {
                width: px(d).into(),
                height: px(d).into(),
            },
            flex_shrink: 0.0,
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mask = window.content_mask().bounds;
        if bounds.origin.x + bounds.size.width < mask.origin.x
            || bounds.origin.x > mask.origin.x + mask.size.width
            || bounds.origin.y + bounds.size.height < mask.origin.y
            || bounds.origin.y > mask.origin.y + mask.size.height
        {
            return;
        }
        let cx_pt = bounds.origin.x + bounds.size.width * 0.5;
        let cy_pt = bounds.origin.y + bounds.size.height * 0.5;
        let half = bounds.size.width.min(bounds.size.height) * 0.5;
        let paint_layer = |window: &mut Window, img: &Arc<RenderImage>, radius_scale: f32| {
            let r = half * radius_scale;
            if r <= px(0.25) {
                return;
            }
            let rect = Bounds::new(
                gpui::Point::new(cx_pt - r, cy_pt - r),
                gpui::size(r * 2.0, r * 2.0),
            );
            let _ = window.paint_image(rect, rect, Corners::default(), img.clone(), 0, false);
        };
        let (halo_op, mid_op, core_op) = if self.is_dark {
            (0.32, 0.68, 0.96)
        } else {
            (0.22, 0.52, 0.86)
        };
        let core_color = [
            self.color[0] * 0.30 + 0.70,
            self.color[1] * 0.30 + 0.70,
            self.color[2] * 0.30 + 0.70,
        ];
        let halo_img = cached_blob_image(self.color, halo_op, cx);
        let mid_img = cached_blob_image(self.color, mid_op, cx);
        let core_img = cached_blob_image(core_color, core_op, cx);
        paint_layer(window, &halo_img, 1.18);
        paint_layer(window, &mid_img, 0.68);
        paint_layer(window, &core_img, 0.30);
    }
}

/// Renders a static, zero-FPS Gaussian aura ember for resting unread indicators.
pub fn render_agent_aura_ember(diameter: f32, color: gpui::Rgba, is_dark: bool) -> AnyElement {
    AuraEmberElement {
        diameter,
        color: [color.r, color.g, color.b],
        is_dark,
    }
    .into_any_element()
}

/// Renders the compact aura orb with explicit animation `style`, appear/hide `transition`, and
/// frame-rate cap `fps`.
pub fn render_agent_aura_orb_styled(
    state_key: u64,
    diameter: f32,
    active: bool,
    style: AuraStyle,
    transition: AuraTransition,
    fps: AuraFps,
    theme: &ChatTheme,
) -> AnyElement {
    AuraOrbElement {
        state_key,
        diameter,
        colors: theme.aura_primary_colors(),
        is_dark: theme.is_dark,
        active,
        style,
        transition,
        fps,
    }
    .into_any_element()
}

/// Renders an animated, dual-layer rotating conic aura positioned around an avatar of `avatar_size`.
pub fn render_agent_aura(
    id_prefix: impl Into<SharedString>,
    avatar_size: f32,
    theme: &ChatTheme,
) -> AnyElement {
    render_agent_aura_with_fade(id_prefix, avatar_size, false, theme)
}

fn aura_ring_delta(cx: &mut App, period: Duration) -> f32 {
    if cx.reduce_motion() {
        return 0.0;
    }
    let now = cx.background_executor().now();
    let epoch = if let Some(clock) = cx.try_global::<SyncedPulseClock>() {
        clock.epoch
    } else {
        cx.set_global(SyncedPulseClock {
            epoch: now,
            scheduled_ticks: HashMap::new(),
        });
        now
    };
    let elapsed = now.saturating_duration_since(epoch);
    let elapsed_us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
    let period_us = u64::try_from(period.as_micros()).unwrap_or(u64::MAX).max(1);
    ((elapsed_us % period_us) as f64 / period_us as f64) as f32
}

struct AuraRingElement<E> {
    id: ElementId,
    element: Option<E>,
    period: Duration,
    animator: Option<Box<dyn FnOnce(E, f32) -> E + 'static>>,
}

impl<E: IntoElement + 'static> Element for AuraRingElement<E> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let delta = aura_ring_delta(cx, self.period);
        let element = self.element.take().expect("should only be called once");
        let animator = self.animator.take().expect("should only be called once");
        let mut inner = animator(element, delta).into_any_element();
        (inner.request_layout(window, cx), inner)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Renders the agent aura, optionally fading opacity smoothly to 0 when `fading` is true.
pub fn render_agent_aura_with_fade(
    id_prefix: impl Into<SharedString>,
    avatar_size: f32,
    fading: bool,
    theme: &ChatTheme,
) -> AnyElement {
    let prefix = id_prefix.into();
    let pad = aura_padding(avatar_size);
    let aura_size = avatar_size + pad * 2.0;

    let primary_colors = theme.aura_primary_colors();
    let secondary_colors = theme.aura_secondary_colors();
    let (primary_op, secondary_op) = if theme.is_dark {
        (0.86, 0.50)
    } else {
        (0.72, 0.42)
    };
    let fps = current_aura_fps();

    let fade_id = fading.then(|| SharedString::from(format!("{prefix}-fadeout")));

    let aura = AuraRingElement {
        id: ElementId::Name(prefix),
        element: Some(
            div()
                .absolute()
                .left(px(-pad))
                .top(px(-pad))
                .w(px(aura_size))
                .h(px(aura_size)),
        ),
        period: Duration::from_millis(AURA_COMBINED_CYCLE_MS),
        animator: Some(Box::new(move |el, delta| {
            let sample = sample_aura_at(delta);
            el.opacity(sample.alpha).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        let mask = window.content_mask().bounds;
                        if bounds.origin.x + bounds.size.width < mask.origin.x
                            || bounds.origin.x > mask.origin.x + mask.size.width
                            || bounds.origin.y + bounds.size.height < mask.origin.y
                            || bounds.origin.y > mask.origin.y + mask.size.height
                        {
                            return;
                        }
                        if !fading && !cx.reduce_motion() {
                            if let Some(interval) = fps.frame_interval() {
                                schedule_aura_fps_tick(window, cx, interval);
                            } else {
                                window.request_animation_frame();
                            }
                        }
                        let p_img = cached_aura_image_for_cx(&primary_colors, primary_op, true, cx);
                        let s_img =
                            cached_aura_image_for_cx(&secondary_colors, secondary_op, false, cx);
                        let b1 = scaled_bounds(bounds, sample.scale);
                        let _ = window.paint_image(
                            b1,
                            b1,
                            Corners::default(),
                            p_img,
                            sample.primary_frame,
                            false,
                        );
                        let b2 = scaled_bounds(bounds, sample.scale * 0.98);
                        let _ = window.paint_image(
                            b2,
                            b2,
                            Corners::default(),
                            s_img,
                            sample.secondary_frame,
                            false,
                        );
                    },
                )
                .size_full(),
            )
        })),
    };

    if let Some(fade_id) = fade_id {
        let mut anim = Animation::new(Duration::from_millis(450));
        if let Some(interval) = fps.frame_interval() {
            anim = anim.with_max_fps((1.0 / interval.as_secs_f32()).round());
        }
        div()
            .absolute()
            .inset_0()
            .child(aura)
            .with_animation(fade_id, anim, |el, t| el.opacity((1.0 - t).max(0.0)))
            .into_any_element()
    } else {
        aura.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Entity, Render, TestAppContext};
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn sample_aura_at_bounds_and_seamless_loop() {
        assert_eq!(AURA_COMBINED_CYCLE_MS % PRIMARY_ROTATE_DURATION_MS, 0);
        assert_eq!(AURA_COMBINED_CYCLE_MS % SECONDARY_ROTATE_DURATION_MS, 0);
        assert_eq!(AURA_COMBINED_CYCLE_MS % AURA_BREATHE_DURATION_MS, 0);
        assert_eq!(PRIMARY_CYCLES_PER_LOOP.fract(), 0.0);
        assert_eq!(SECONDARY_CYCLES_PER_LOOP.fract(), 0.0);
        assert_eq!(BREATHE_CYCLES_PER_LOOP.fract(), 0.0);

        let start = sample_aura_at(0.0);
        let wrap = sample_aura_at(1.0);
        assert_eq!(start.primary_frame, 0);
        assert_eq!(start.secondary_frame, 0);
        assert_eq!(wrap.primary_frame, start.primary_frame);
        assert_eq!(wrap.secondary_frame, start.secondary_frame);
        assert!((start.scale - wrap.scale).abs() < 1e-4);
        assert!((start.alpha - wrap.alpha).abs() < 1e-4);

        for i in 0..=1000 {
            let d = i as f32 / 1000.0;
            let s = sample_aura_at(d);
            assert!(s.primary_frame < FRAME_COUNT);
            assert!(s.secondary_frame < FRAME_COUNT);
            assert!((0.86..=1.05).contains(&s.scale));
            assert!((0.56..=1.0).contains(&s.alpha));
        }

        let nan_sample = sample_aura_at(f32::NAN);
        assert_eq!(nan_sample.primary_frame, 0);
        assert_eq!(nan_sample.secondary_frame, 0);
        assert!(nan_sample.scale.is_finite());
        assert!(nan_sample.alpha.is_finite());
    }

    #[test]
    fn cached_aura_image_distinguishes_opacity_and_direction() {
        let colors = [[0.2, 0.4, 0.8]; 4];
        let a = cached_aura_image(&colors, 0.86, true);
        let b = cached_aura_image(&colors, 0.86, true);
        let c = cached_aura_image(&colors, 0.50, true);
        let d = cached_aura_image(&colors, 0.86, false);

        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &c));
        assert!(!Arc::ptr_eq(&a, &d));
    }

    #[gpui::test]
    fn staggered_synced_pulse_elements_share_single_12fps_tick(cx: &mut TestAppContext) {
        struct TwoPulsesView {
            mount_second: bool,
            renders: Rc<Cell<usize>>,
        }
        impl Render for TwoPulsesView {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                div()
                    .child(synced_pulse_element(
                        "pulse-a",
                        div().w(px(10.)).h(px(10.)),
                        Duration::from_millis(AURA_BREATHE_DURATION_MS),
                        |el, t| el.opacity(0.4 + 0.6 * t),
                    ))
                    .when(self.mount_second, |d| {
                        d.child(synced_pulse_element(
                            "pulse-b",
                            div().w(px(10.)).h(px(10.)),
                            Duration::from_millis(AURA_BREATHE_DURATION_MS),
                            |el, t| el.opacity(0.4 + 0.6 * t),
                        ))
                    })
            }
        }

        let renders = Rc::new(Cell::new(0));
        let (view, mut cx) = cx.add_window_view(|_, _| TwoPulsesView {
            mount_second: false,
            renders: Rc::clone(&renders),
        });
        let cx = &mut cx;
        assert!(renders.get() >= 1);

        let notifies = Rc::new(Cell::new(0usize));
        let notifies_ref = Rc::clone(&notifies);
        let _obs = cx.update(|_, cx| {
            cx.observe(&view, move |_, _| {
                notifies_ref.set(notifies_ref.get() + 1);
            })
        });

        // Stagger mounting the second pulse 35 ms into the tick interval.
        cx.executor().advance_clock(Duration::from_millis(35));
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            v.mount_second = true;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let baseline_notifies = notifies.get();
        let mut last_notifies = baseline_notifies;

        // Advance 1 full second in 1 ms steps, redrawing only when notified;
        // both pulses must coalesce to ~12 ticks, never 24.
        for _ in 0..1000 {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
            let cur = notifies.get();
            if cur != last_notifies {
                last_notifies = cur;
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                });
            }
        }
        let delta_notifies = notifies.get() - baseline_notifies;
        assert!(
            (11..=13).contains(&delta_notifies),
            "expected ~12 coalesced ticks in 1s, got {delta_notifies}"
        );
    }

    #[gpui::test]
    fn mid_interval_redraw_within_coalesce_window_does_not_duplicate_notify(
        cx: &mut TestAppContext,
    ) {
        struct SinglePulseView;
        impl Render for SinglePulseView {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                synced_pulse_element(
                    "single-pulse",
                    div().w(px(10.)).h(px(10.)),
                    Duration::from_millis(AURA_BREATHE_DURATION_MS),
                    |el, t| el.opacity(0.4 + 0.6 * t),
                )
            }
        }

        let (view, mut cx) = cx.add_window_view(|_, _| SinglePulseView);
        let cx = &mut cx;
        let notifies = Rc::new(Cell::new(0usize));
        let notifies_ref = Rc::clone(&notifies);
        let _obs = cx.update(|_, cx| {
            cx.observe(&view, move |_, _| {
                notifies_ref.set(notifies_ref.get() + 1);
            })
        });

        // Advance to 75 ms (8.333 ms before tick 1 — strictly inside MIN_COALESCE_WAIT_US).
        cx.executor().advance_clock(Duration::from_millis(75));
        cx.run_until_parked();
        assert_eq!(notifies.get(), 0);

        // Trigger a mid-interval redraw; this supersedes tick 1 with tick 2 (166.666 ms).
        view.update(cx, |_, cx| {
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let win_id = window.window_handle().window_id();
            let scheduled = cx
                .global::<SyncedPulseClock>()
                .scheduled_ticks
                .get(&win_id)
                .expect("scheduled window tick");
            assert_eq!(scheduled.tick, 2);
        });
        let baseline = notifies.get();

        // Advance past tick 1 (to 90 ms): superseded timer must NOT notify.
        cx.executor().advance_clock(Duration::from_millis(15));
        cx.run_until_parked();
        assert_eq!(
            notifies.get(),
            baseline,
            "superseded tick-1 timer must not produce a duplicate notify"
        );

        // Advance past tick 2 (to 170 ms): tick 2 fires exactly once.
        cx.executor().advance_clock(Duration::from_millis(80));
        cx.run_until_parked_with_frame();
        assert_eq!(notifies.get(), baseline + 1);

        // Tick 2 notified the view and the frame above redrew it, scheduling tick 3 (~250 ms).
        // Within tick 3's window (at 220 ms), no extra stray notify fires.
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        assert_eq!(notifies.get(), baseline + 1);

        // Advancing past tick 3 (to 260 ms) fires exactly once more.
        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
        assert_eq!(notifies.get(), baseline + 2);
    }

    #[gpui::test]
    fn multiple_views_in_same_window_share_single_timer_tick(cx: &mut TestAppContext) {
        struct ChildPulseView {
            id: &'static str,
        }
        impl Render for ChildPulseView {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                synced_pulse_element(
                    self.id,
                    div().w(px(10.)).h(px(10.)),
                    Duration::from_millis(AURA_BREATHE_DURATION_MS),
                    |el, t| el.opacity(0.4 + 0.6 * t),
                )
            }
        }

        struct ParentView {
            child_a: Entity<ChildPulseView>,
            child_b: Entity<ChildPulseView>,
        }
        impl Render for ParentView {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .child(self.child_a.clone())
                    .child(self.child_b.clone())
            }
        }

        let (parent, mut cx) = cx.add_window_view(|_, cx| ParentView {
            child_a: cx.new(|_| ChildPulseView { id: "child-a" }),
            child_b: cx.new(|_| ChildPulseView { id: "child-b" }),
        });
        let cx = &mut cx;
        let (child_a, child_b) = cx.update(|_, cx| {
            let p = parent.read(cx);
            (p.child_a.clone(), p.child_b.clone())
        });

        cx.update(|window, cx| {
            let win_id = window.window_handle().window_id();
            let clock = cx.global::<SyncedPulseClock>();
            assert_eq!(clock.scheduled_ticks.len(), 1);
            let entry = clock
                .scheduled_ticks
                .get(&win_id)
                .expect("scheduled window tick");
            assert_eq!(entry.views.len(), 2);
            assert!(entry.views.contains(&child_a.entity_id()));
            assert!(entry.views.contains(&child_b.entity_id()));
        });

        let notifies_a = Rc::new(Cell::new(0usize));
        let notifies_b = Rc::new(Cell::new(0usize));
        let notifies_a_ref = Rc::clone(&notifies_a);
        let notifies_b_ref = Rc::clone(&notifies_b);
        let _obs_a = cx.update(|_, cx| {
            cx.observe(&child_a, move |_, _| {
                notifies_a_ref.set(notifies_a_ref.get() + 1);
            })
        });
        let _obs_b = cx.update(|_, cx| {
            cx.observe(&child_b, move |_, _| {
                notifies_b_ref.set(notifies_b_ref.get() + 1);
            })
        });

        let baseline_a = notifies_a.get();
        let baseline_b = notifies_b.get();
        let mut last_a = baseline_a;
        let mut last_b = baseline_b;

        for _ in 0..1000 {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
            let cur_a = notifies_a.get();
            let cur_b = notifies_b.get();
            if cur_a != last_a || cur_b != last_b {
                assert_eq!(
                    cur_a - last_a,
                    cur_b - last_b,
                    "both views in the same window must wake on the exact same tick"
                );
                last_a = cur_a;
                last_b = cur_b;
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                });
            }
        }

        let delta_a = notifies_a.get() - baseline_a;
        let delta_b = notifies_b.get() - baseline_b;
        assert_eq!(delta_a, delta_b);
        assert!(
            (11..=13).contains(&delta_a),
            "expected ~12 shared window ticks in 1s, got {delta_a}"
        );
    }

    #[test]
    fn gaussian_blob_alpha_is_smooth_and_ring_stays_hollow() {
        assert!((gaussian_blob_alpha(0.0) - 1.0).abs() < f32::EPSILON);
        assert!(gaussian_blob_alpha(0.5) > 0.0 && gaussian_blob_alpha(0.5) < 1.0);
        assert!(gaussian_blob_alpha(0.3) > gaussian_blob_alpha(0.7));
        assert_eq!(gaussian_blob_alpha(1.0), 0.0);
        assert!(radial_alpha(0.0) < 0.1);
    }

    #[test]
    fn orb_transition_disperses_and_coalesces_smoothly() {
        let now = Instant::now();
        let disappearing = OrbTransitionState {
            active: false,
            started_at: Some(now),
            last_seen: now,
            from_energy: 1.0,
        };
        let (e_start, d_start, anim_start) = eval_orb_transition(disappearing, now);
        assert!((e_start - 1.0).abs() < 1e-4);
        assert!(d_start.abs() < 1e-4);
        assert!(anim_start);

        let (e_mid, d_mid, anim_mid) =
            eval_orb_transition(disappearing, now + Duration::from_millis(200));
        assert!(e_mid > 0.0 && e_mid < 1.0);
        assert!(d_mid > 0.0 && d_mid < 1.0);
        assert!(anim_mid);

        let (e_end, d_end, anim_end) =
            eval_orb_transition(disappearing, now + Duration::from_secs(1));
        assert_eq!(e_end, 0.0);
        assert_eq!(d_end, 0.0);
        assert!(!anim_end);

        let appearing = OrbTransitionState {
            active: true,
            started_at: Some(now),
            last_seen: now,
            from_energy: 0.0,
        };
        let (ae_mid, ad_mid, aanim_mid) =
            eval_orb_transition(appearing, now + Duration::from_millis(200));
        assert!(ae_mid > 0.0 && ae_mid < 1.0);
        assert!(ad_mid > 0.0 && ad_mid < 1.0);
        assert!(aanim_mid);
    }

    #[test]
    fn global_aura_fps_round_trip() {
        let prev = current_aura_fps();
        for fps in AuraFps::ALL {
            set_aura_fps(fps);
            assert_eq!(current_aura_fps(), fps);
        }
        set_aura_fps(prev);
    }
}
