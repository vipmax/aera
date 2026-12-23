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

const TEX_SIZE: u32 = 96;
const FRAME_COUNT: usize = 60;
const PEAK_RADIUS: f32 = 0.56;
pub const AURA_BREATHE_DURATION_MS: u64 = 2400;
/// Cap aura redraw cadence to match its 60-frame sprite budget while keeping
/// CPU and Metal presentation overhead low on 60–120 Hz displays.
pub const AURA_MAX_FPS: f32 = 12.0;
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

/// Element driving an animation phase-locked to the shared `AURA_MAX_FPS` ticker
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

fn cached_aura_image(
    colors: &[[f32; 3]; 4],
    layer_opacity: f32,
    clockwise: bool,
) -> Arc<RenderImage> {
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
        return existing;
    }
    let built = build_conic_frames(colors, safe_opacity, clockwise);
    CACHE.with(|cache| {
        let mut guard = cache.borrow_mut();
        if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
            let last = guard.len() - 1;
            if pos != last {
                guard[pos..].rotate_left(1);
            }
            return;
        }
        if guard.len() >= AURA_CACHE_CAPACITY {
            guard.remove(0);
        }
        guard.push((key, built.clone()));
    });
    built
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

/// Renders an animated, dual-layer rotating conic aura positioned around an avatar of `avatar_size`.
pub fn render_agent_aura(
    id_prefix: impl Into<SharedString>,
    avatar_size: f32,
    theme: &ChatTheme,
) -> AnyElement {
    render_agent_aura_with_fade(id_prefix, avatar_size, false, theme)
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
    let primary_img = cached_aura_image(&primary_colors, primary_op, true);
    let secondary_img = cached_aura_image(&secondary_colors, secondary_op, false);

    let fade_id = fading.then(|| SharedString::from(format!("{prefix}-fadeout")));

    let aura = synced_pulse_element(
        prefix,
        div()
            .absolute()
            .left(px(-pad))
            .top(px(-pad))
            .w(px(aura_size))
            .h(px(aura_size)),
        Duration::from_millis(AURA_COMBINED_CYCLE_MS),
        move |el, delta| {
            let sample = sample_aura_at(delta);
            let p_img = primary_img.clone();
            let s_img = secondary_img.clone();
            el.opacity(sample.alpha).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        let b1 = scaled_bounds(bounds, sample.scale);
                        let _ = window.paint_image(
                            b1,
                            b1,
                            Corners::default(),
                            p_img.clone(),
                            sample.primary_frame,
                            false,
                        );
                        let b2 = scaled_bounds(bounds, sample.scale * 0.98);
                        let _ = window.paint_image(
                            b2,
                            b2,
                            Corners::default(),
                            s_img.clone(),
                            sample.secondary_frame,
                            false,
                        );
                    },
                )
                .size_full(),
            )
        },
    );

    if let Some(fade_id) = fade_id {
        div()
            .absolute()
            .inset_0()
            .child(aura)
            .with_animation(
                fade_id,
                Animation::new(Duration::from_millis(450)).with_max_fps(AURA_MAX_FPS),
                |el, t| el.opacity((1.0 - t).max(0.0)),
            )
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
}
