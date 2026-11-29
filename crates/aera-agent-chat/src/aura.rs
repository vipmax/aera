//! Multi-color glowing aura around the active working agent avatar.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Bounds, Corners, Pixels, RenderImage, SharedString,
    canvas, div, prelude::*, pulsating_between, px,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

use crate::theme::ChatTheme;

const TEX_SIZE: u32 = 96;
const FRAME_COUNT: usize = 60;
const PEAK_RADIUS: f32 = 0.56;
pub const AURA_BREATHE_DURATION_MS: u64 = 2400;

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

type AuraCacheKey = ([[u8; 3]; 4], bool);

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
    static CACHE: OnceLock<Mutex<HashMap<AuraCacheKey, Arc<RenderImage>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (quantize_colors(colors), clockwise);
    if let Ok(guard) = cache.lock()
        && let Some(existing) = guard.get(&key)
    {
        return existing.clone();
    }
    let built = build_conic_frames(colors, layer_opacity, clockwise);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 16 {
            guard.clear();
        }
        guard.insert(key, built.clone());
    }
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
    let fade_id: SharedString = format!("{prefix}-fadeout").into();
    let pad = aura_padding(avatar_size);
    let aura_size = avatar_size + pad * 2.0;

    let id_primary: SharedString = format!("{prefix}-cw").into();
    let id_secondary: SharedString = format!("{prefix}-ccw").into();
    let id_breathe: SharedString = format!("{prefix}-breathe").into();

    let primary_colors = theme.aura_primary_colors();
    let secondary_colors = theme.aura_secondary_colors();
    let (primary_op, secondary_op) = if theme.is_dark {
        (0.86, 0.50)
    } else {
        (0.72, 0.42)
    };
    let primary_img = cached_aura_image(&primary_colors, primary_op, true);
    let secondary_img = cached_aura_image(&secondary_colors, secondary_op, false);

    let primary_layer = div().absolute().inset_0().with_animation(
        id_primary,
        Animation::new(Duration::from_millis(3000)).repeat_synced(),
        move |el, delta| {
            let frame = ((delta * FRAME_COUNT as f32).floor() as usize) % FRAME_COUNT;
            let img = primary_img.clone();
            el.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        let _ = window.paint_image(
                            bounds,
                            bounds,
                            Corners::default(),
                            img.clone(),
                            frame,
                            false,
                        );
                    },
                )
                .size_full(),
            )
        },
    );

    let secondary_layer = div().absolute().inset_0().with_animation(
        id_secondary,
        Animation::new(Duration::from_millis(4700)).repeat_synced(),
        move |el, delta| {
            let frame = ((delta * FRAME_COUNT as f32).floor() as usize) % FRAME_COUNT;
            let img = secondary_img.clone();
            el.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        let b = scaled_bounds(bounds, 0.98);
                        let _ =
                            window.paint_image(b, b, Corners::default(), img.clone(), frame, false);
                    },
                )
                .size_full(),
            )
        },
    );

    let aura = div()
        .absolute()
        .left(px(-pad))
        .top(px(-pad))
        .w(px(aura_size))
        .h(px(aura_size))
        .child(primary_layer)
        .child(secondary_layer)
        .with_animation(
            id_breathe,
            Animation::new(Duration::from_millis(AURA_BREATHE_DURATION_MS))
                .repeat_synced()
                .with_easing(pulsating_between(0.0, 1.0)),
            move |el, t| {
                let scale = 0.86 + 0.19 * t;
                let alpha = 0.56 + 0.44 * t;
                let s = aura_size * scale;
                let offset = (avatar_size - s) * 0.5;
                el.left(px(offset))
                    .top(px(offset))
                    .w(px(s))
                    .h(px(s))
                    .opacity(alpha)
            },
        );

    if fading {
        div()
            .absolute()
            .inset_0()
            .child(aura)
            .with_animation(
                fade_id,
                Animation::new(Duration::from_millis(450)),
                |el, t| el.opacity((1.0 - t).max(0.0)),
            )
            .into_any_element()
    } else {
        aura.into_any_element()
    }
}
