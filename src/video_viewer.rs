//! Fullscreen video and audio viewer modal for native macOS playback (`AVFoundation` +
//! `gpui::surface`) with automatic fallback to the system default player for unsupported formats.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

/// Supported playback speed presets cycled by the speed button and `[` / `]` shortcuts.
pub(crate) const PLAYBACK_RATES: &[f32] = &[0.25, 0.5, 1.0, 1.5, 2.0];

/// Default arrow-key seek jump for normal-length media.
pub(crate) const DEFAULT_SEEK_STEP_SECS: f64 = 3.0;
/// Fine (`Shift` + arrow) seek jump for normal-length media.
pub(crate) const DEFAULT_FINE_SEEK_STEP_SECS: f64 = 1.0;

pub(crate) const MIN_VIDEO_ZOOM: f32 = 0.1;
pub(crate) const MAX_VIDEO_ZOOM: f32 = 8.0;
#[cfg(target_os = "macos")]
const VIDEO_ZOOM_STEP_FACTOR: f32 = 1.25;
#[cfg(target_os = "macos")]
const VIDEO_STAGE_PADDING_PX: f32 = 48.0;
#[cfg(target_os = "macos")]
const VIDEO_TOP_INSET_PX: f32 = 58.0;
#[cfg(target_os = "macos")]
const VIDEO_BOTTOM_INSET_PX: f32 = 68.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum VideoZoomMode {
    Fit,
    Custom(f32),
}

/// Computes the scale factor that fits `(nat_w, nat_h)` inside the safe area `(avail_w, avail_h)`
/// without upscaling past `1.0` (`100%`) so videos open crisp and never hide under window chrome.
#[must_use]
pub(crate) fn compute_video_fit_scale(avail_w: f32, avail_h: f32, nat_w: f32, nat_h: f32) -> f32 {
    if !avail_w.is_finite()
        || !avail_h.is_finite()
        || !nat_w.is_finite()
        || !nat_h.is_finite()
        || avail_w <= 1.0
        || avail_h <= 1.0
        || nat_w <= 0.0
        || nat_h <= 0.0
    {
        return 1.0;
    }
    let w = avail_w.max(32.0);
    let h = avail_h.max(32.0);
    (w / nat_w)
        .min(h / nat_h)
        .min(1.0)
        .clamp(MIN_VIDEO_ZOOM, MAX_VIDEO_ZOOM)
}

/// Clamps video pan offsets so the zoomed frame cannot be dragged completely out of view.
#[must_use]
pub(crate) fn clamp_video_pan(
    pan: (f32, f32),
    disp_w: f32,
    disp_h: f32,
    stage_w: f32,
    stage_h: f32,
) -> (f32, f32) {
    if !stage_w.is_finite()
        || !stage_h.is_finite()
        || !pan.0.is_finite()
        || !pan.1.is_finite()
        || stage_w <= 1.0
        || stage_h <= 1.0
    {
        return (0.0, 0.0);
    }
    let margin = 24.0;
    let max_x = if disp_w > stage_w + 1.0 {
        ((disp_w - stage_w) * 0.5 + margin).max(0.0)
    } else {
        0.0
    };
    let max_y = if disp_h > stage_h + 1.0 {
        ((disp_h - stage_h) * 0.5 + margin).max(0.0)
    } else {
        0.0
    };
    (pan.0.clamp(-max_x, max_x), pan.1.clamp(-max_y, max_y))
}

/// Adjusts pan when zooming around a cursor position relative to stage center.
#[must_use]
pub(crate) fn zoom_video_pan_around_cursor(
    old_pan: (f32, f32),
    old_scale: f32,
    new_scale: f32,
    cursor_rel_center: (f32, f32),
) -> (f32, f32) {
    let ratio = new_scale / old_scale.max(0.001);
    (
        cursor_rel_center.0 - (cursor_rel_center.0 - old_pan.0) * ratio,
        cursor_rel_center.1 - (cursor_rel_center.1 - old_pan.1) * ratio,
    )
}

/// Computes an adaptive arrow-key seek step in seconds.
///
/// Uses `3.0s` (`1.0s` with `Shift`) for normal/long media, and scales down smoothly for short
/// clips so pressing `←`/`→` gives roughly 8–10 steps across the clip.
#[must_use]
pub(crate) fn adaptive_seek_step_secs(duration_secs: f64, fine: bool) -> f64 {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return if fine {
            DEFAULT_FINE_SEEK_STEP_SECS
        } else {
            DEFAULT_SEEK_STEP_SECS
        };
    }

    let step = if duration_secs >= 24.0 {
        DEFAULT_SEEK_STEP_SECS
    } else if duration_secs >= 16.0 {
        2.0
    } else if duration_secs >= 12.0 {
        1.5
    } else if duration_secs >= 8.0 {
        1.0
    } else if duration_secs >= 4.0 {
        0.5
    } else if duration_secs >= 2.0 {
        0.25
    } else {
        (duration_secs / 8.0).clamp(0.1, 0.25)
    };

    if fine {
        (step / 3.0).clamp(0.05, DEFAULT_FINE_SEEK_STEP_SECS)
    } else {
        step
    }
}

/// Formats a signed seek delta badge such as `+3s` or `-0.5s`.
#[must_use]
pub(crate) fn format_seek_delta(delta_secs: f64) -> String {
    if !delta_secs.is_finite() {
        return "0s".to_string();
    }
    let sign = if delta_secs >= 0.0 { "+" } else { "−" };
    let abs = delta_secs.abs();
    if (abs - abs.round()).abs() < 0.04 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let whole = abs.round() as u64;
        format!("{sign}{whole}s")
    } else if (abs * 10.0 - (abs * 10.0).round()).abs() < 0.05 {
        format!("{sign}{abs:.1}s")
    } else {
        format!("{sign}{abs:.2}s")
    }
}

/// Formats a non-negative duration in seconds as `M:SS` or `H:MM:SS`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn format_video_time(seconds: f64) -> String {
    let secs = if seconds.is_finite() && seconds > 0.0 {
        seconds.floor() as u64
    } else {
        0
    };
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem_secs = secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{rem_secs:02}")
    } else {
        format!("{mins}:{rem_secs:02}")
    }
}

/// Formats a timestamp with tenths of a second (`0:02.4`) when duration is under 10 seconds.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn format_video_time_for_duration(seconds: f64, duration_secs: f64) -> String {
    if duration_secs.is_finite() && duration_secs > 0.0 && duration_secs < 10.0 {
        let clamped = if seconds.is_finite() && seconds > 0.0 {
            seconds
        } else {
            0.0
        };
        let total_tenths = (clamped * 10.0).floor() as u64;
        let secs = total_tenths / 10;
        let tenths = total_tenths % 10;
        let mins = secs / 60;
        let rem_secs = secs % 60;
        format!("{mins}:{rem_secs:02}.{tenths}")
    } else {
        format_video_time(seconds)
    }
}

/// Formats a file size in bytes into a human-readable string (`4.2 MB`, `812 KB`, etc.).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub(crate) fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats a bitrate in bits per second (`8.4 Mbps`, `320 kbps`).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub(crate) fn format_bitrate(bps: u64) -> String {
    if bps >= 1_000_000 {
        format!("{:.1} Mbps", bps as f64 / 1_000_000.0)
    } else if bps >= 1_000 {
        format!("{:.0} kbps", bps as f64 / 1_000.0)
    } else {
        format!("{bps} bps")
    }
}

/// Formats a playback speed preset (e.g. `1×`, `0.5×`, `0.25×`).
#[must_use]
pub(crate) fn format_playback_rate(rate: f32) -> &'static str {
    if (rate - 0.25).abs() < 0.01 {
        "0.25×"
    } else if (rate - 0.5).abs() < 0.01 {
        "0.5×"
    } else if (rate - 1.5).abs() < 0.01 {
        "1.5×"
    } else if (rate - 2.0).abs() < 0.01 {
        "2×"
    } else {
        "1×"
    }
}

/// Returns the next playback rate preset (wrapping around from fastest to slowest).
#[must_use]
pub(crate) fn next_playback_rate(current: f32) -> f32 {
    let idx = PLAYBACK_RATES
        .iter()
        .position(|&r| (r - current).abs() < 0.02)
        .unwrap_or(2);
    PLAYBACK_RATES[(idx + 1) % PLAYBACK_RATES.len()]
}

/// Steps playback rate slower (`delta < 0`) or faster (`delta > 0`), clamped to [`PLAYBACK_RATES`].
#[must_use]
pub(crate) fn step_playback_rate(current: f32, delta: isize) -> f32 {
    let idx = PLAYBACK_RATES
        .iter()
        .position(|&r| (r - current).abs() < 0.02)
        .unwrap_or(2);
    let next = idx
        .saturating_add_signed(delta)
        .min(PLAYBACK_RATES.len().saturating_sub(1));
    PLAYBACK_RATES[next]
}

/// Computes a clamped `[0.0, 1.0]` slider fraction from pointer X and track bounds.
#[must_use]
pub(crate) fn scrub_fraction_from_x(pointer_x: f32, track_left: f32, track_width: f32) -> f64 {
    if !pointer_x.is_finite()
        || !track_left.is_finite()
        || !track_width.is_finite()
        || track_width <= 1.0
    {
        return 0.0;
    }
    f64::from(((pointer_x - track_left) / track_width).clamp(0.0, 1.0))
}

#[cfg(target_os = "macos")]
mod macos_modal {
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use aera_agent_chat::ChatTheme;
    use gpui::{
        Bounds, ClipboardItem, Context, CursorStyle, EventEmitter, FocusHandle, Focusable,
        FontWeight, Image, ImageFormat, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, ObjectFit, PinchEvent, Pixels, Point, ScrollDelta, ScrollEvent, SharedString,
        Task, Window, canvas, div, prelude::*, px, rgba, surface, svg,
    };

    use super::{
        MAX_VIDEO_ZOOM, MIN_VIDEO_ZOOM, VIDEO_BOTTOM_INSET_PX, VIDEO_STAGE_PADDING_PX,
        VIDEO_TOP_INSET_PX, VIDEO_ZOOM_STEP_FACTOR, VideoZoomMode, adaptive_seek_step_secs,
        clamp_video_pan, compute_video_fit_scale, format_bitrate, format_file_size,
        format_playback_rate, format_seek_delta, format_video_time_for_duration,
        next_playback_rate, scrub_fraction_from_x, step_playback_rate,
        zoom_video_pan_around_cursor,
    };
    use crate::video_player::{MacVideoPlayer, VideoPlayerStatus};

    const VOLUME_KEY_STEP: f32 = 0.1;
    const DRAG_THRESHOLD_PX: f32 = 4.0;
    const PAUSED_POLL_BUDGET: u8 = 24;
    const AUDIO_POLL_INTERVAL: Duration = Duration::from_millis(100);
    const CONTROLS_HIDE_DELAY: Duration = Duration::from_millis(2500);
    const SEEK_BADGE_DURATION: Duration = Duration::from_millis(750);
    const COPIED_BADGE_DURATION: Duration = Duration::from_millis(1400);

    const PLAY_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><path d="M4.2 2.8a.75.75 0 0 1 1.13-.65l8.1 4.95a.75.75 0 0 1 0 1.28l-8.1 4.95A.75.75 0 0 1 4.2 12.7V2.8Z"/></svg>"#;
    const PAUSE_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><rect x="3.5" y="2.5" width="3.2" height="11" rx="0.9"/><rect x="9.3" y="2.5" width="3.2" height="11" rx="0.9"/></svg>"#;
    const SEEK_BACK_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><path d="M7.9 4.1a.65.65 0 0 0-1.02-.54L1.9 7.46a.68.68 0 0 0 0 1.08l4.98 3.9a.65.65 0 0 0 1.02-.54V4.1Z"/><path d="M14.1 4.1a.65.65 0 0 0-1.02-.54L8.1 7.46a.68.68 0 0 0 0 1.08l4.98 3.9a.65.65 0 0 0 1.02-.54V4.1Z"/></svg>"#;
    const SEEK_FWD_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><path d="M1.9 4.1a.65.65 0 0 1 1.02-.54l4.98 3.9a.68.68 0 0 1 0 1.08l-4.98 3.9a.65.65 0 0 1-1.02-.54V4.1Z"/><path d="M8.1 4.1a.65.65 0 0 1 1.02-.54l4.98 3.9a.68.68 0 0 1 0 1.08l-4.98 3.9a.65.65 0 0 1-1.02-.54V4.1Z"/></svg>"#;
    const STEP_BACK_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><rect x="2.8" y="3.2" width="1.8" height="9.6" rx="0.7"/><path d="M12.4 3.5a.7.7 0 0 0-1.08-.59L5.9 7.36a.7.7 0 0 0 0 1.18l5.42 4.45a.7.7 0 0 0 1.08-.59V3.5Z"/></svg>"#;
    const STEP_FWD_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><rect x="11.4" y="3.2" width="1.8" height="9.6" rx="0.7"/><path d="M3.6 3.5a.7.7 0 0 1 1.08-.59l5.42 4.45a.7.7 0 0 1 0 1.18l-5.42 4.45a.7.7 0 0 1-1.08-.59V3.5Z"/></svg>"#;
    const VOLUME_HIGH_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2.2 6.2h2.5l3.3-2.9v9.4L4.7 9.8H2.2z"/><path d="M10.7 5.6a3.4 3.4 0 0 1 0 4.8"/><path d="M12.8 3.8a6 6 0 0 1 0 8.4"/></svg>"#;
    const VOLUME_LOW_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2.2 6.2h2.5l3.3-2.9v9.4L4.7 9.8H2.2z"/><path d="M10.7 5.6a3.4 3.4 0 0 1 0 4.8"/></svg>"#;
    const VOLUME_OFF_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2.2 6.2h2.5l3.3-2.9v9.4L4.7 9.8H2.2z"/><path d="m10.8 6 3.2 4"/><path d="m14 6-3.2 4"/></svg>"#;
    const LOOP_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M11.2 2.8 13.4 5l-2.2 2.2"/><path d="M2.6 7.5V6.2A1.2 1.2 0 0 1 3.8 5h9.6"/><path d="M4.8 13.2 2.6 11l2.2-2.2"/><path d="M13.4 8.5v1.3a1.2 1.2 0 0 1-1.2 1.2H2.6"/></svg>"#;
    const EXTERNAL_OPEN_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M5 11L11 5"/><path d="M6.2 5H11V9.8"/></svg>"#;
    const FOLDER_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2 4.25A1.25 1.25 0 0 1 3.25 3h3l1.35 1.5h5.15A1.25 1.25 0 0 1 14 5.75v6A1.25 1.25 0 0 1 12.75 13H3.25A1.25 1.25 0 0 1 2 11.75z"/></svg>"#;
    const COPY_FRAME_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.6"/><circle cx="6" cy="6.6" r="1.1"/><path d="m13.6 10.6-3.1-3-3.5 3.4-1.7-1.6-3 2.8"/></svg>"#;
    const SEND_CHAT_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2.5 3.5h11a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H6.2l-3.2 2.4V11.5h-.5a1 1 0 0 1-1-1v-6a1 1 0 0 1 1-1z"/><path d="M8 9.2V5.6"/><path d="M6.2 7.2 8 5.4l1.8 1.8"/></svg>"#;
    const MUSIC_NOTE_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M6 12V3.6l7-1.4v8.4"/><circle cx="4.3" cy="12" r="1.7"/><circle cx="11.3" cy="10.6" r="1.7"/></svg>"#;

    const fn reveal_in_file_manager_label() -> &'static str {
        #[cfg(target_os = "macos")]
        {
            "Reveal in Finder"
        }
        #[cfg(target_os = "windows")]
        {
            "Show in Explorer"
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            "Show in File Manager"
        }
    }

    struct ViewerTooltip {
        text: &'static str,
        theme: ChatTheme,
    }

    impl ViewerTooltip {
        #[allow(clippy::new_ret_no_self)]
        fn new(text: &'static str, theme: ChatTheme, cx: &mut gpui::App) -> gpui::AnyView {
            cx.new(|_| Self { text, theme }).into()
        }
    }

    impl gpui::Render for ViewerTooltip {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let t = &self.theme;
            div()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(5.))
                .bg(t.surface_elevated)
                .border_1()
                .border_color(t.border)
                .text_xs()
                .text_color(t.fg)
                .child(self.text)
        }
    }

    /// Transient badge state for toolbar actions (`Copy Frame`, `Copy Path`, `Send to Chat`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StatusBadge {
        None,
        CopiedFrame,
        CopiedPath,
        SentToChat,
    }

    /// Events emitted by [`VideoViewerModal`] to its host (`AeraApp`).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) enum VideoViewerEvent {
        Closed,
        OpenWithSystem(PathBuf),
        RevealInFileManager(PathBuf),
        SendFrameToChat(Vec<u8>),
    }

    /// Fullscreen overlay video/audio player modal powered by macOS `AVFoundation` + `gpui::surface`.
    pub(crate) struct VideoViewerModal {
        path: PathBuf,
        title: SharedString,
        theme: ChatTheme,
        player: MacVideoPlayer,
        focus_handle: FocusHandle,
        pub(crate) previous_focus: Option<FocusHandle>,
        needs_initial_focus: bool,
        stage_bounds: Rc<Cell<Bounds<Pixels>>>,
        scrubber_bounds: Rc<Cell<Bounds<Pixels>>>,
        volume_bounds: Rc<Cell<Bounds<Pixels>>>,
        zoom_mode: VideoZoomMode,
        pan: (f32, f32),
        drag_start: Option<Point<Pixels>>,
        drag_last: Option<Point<Pixels>>,
        drag_moved: bool,
        drag_started_on_video: bool,
        seen_single_mouse_down: bool,
        was_playing_before_single_click: Option<bool>,
        scrubbing: bool,
        scrubbing_volume: bool,
        was_playing_before_scrub: bool,
        scrub_target_secs: f64,
        scrubber_hover_frac: Option<f32>,
        ab_point_a: Option<f64>,
        ab_point_b: Option<f64>,
        info_popover_open: bool,
        pointer_over_chrome: bool,
        last_activity_at: Instant,
        controls_hidden: bool,
        hide_task: Option<Task<()>>,
        hide_seq: u64,
        seek_badge: Option<(String, Instant)>,
        seek_badge_seq: u64,
        seek_badge_task: Option<Task<()>>,
        status_badge: StatusBadge,
        status_badge_seq: u64,
        status_badge_task: Option<Task<()>>,
        last_width: u32,
        last_height: u32,
        last_duration_secs: f64,
        last_current_secs: f64,
        pending_frame_polls: u8,
        audio_poll_task: Option<Task<()>>,
        fallback_dispatched: bool,
    }

    impl std::fmt::Debug for VideoViewerModal {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("VideoViewerModal")
                .field("path", &self.path)
                .field("title", &self.title)
                .field("scrubbing", &self.scrubbing)
                .field("info_popover_open", &self.info_popover_open)
                .field("last_width", &self.last_width)
                .field("last_height", &self.last_height)
                .finish_non_exhaustive()
        }
    }

    impl EventEmitter<VideoViewerEvent> for VideoViewerModal {}

    impl Focusable for VideoViewerModal {
        fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl VideoViewerModal {
        pub(crate) fn new(
            path: PathBuf,
            player: MacVideoPlayer,
            theme: ChatTheme,
            cx: &mut Context<Self>,
        ) -> Self {
            let title = path.file_name().and_then(|n| n.to_str()).map_or_else(
                || SharedString::from("Media"),
                |s| SharedString::from(s.to_string()),
            );
            let mut modal = Self {
                path,
                title,
                theme,
                player,
                focus_handle: cx.focus_handle(),
                previous_focus: None,
                needs_initial_focus: true,
                stage_bounds: Rc::new(Cell::new(Bounds::default())),
                scrubber_bounds: Rc::new(Cell::new(Bounds::default())),
                volume_bounds: Rc::new(Cell::new(Bounds::default())),
                zoom_mode: VideoZoomMode::Fit,
                pan: (0.0, 0.0),
                drag_start: None,
                drag_last: None,
                drag_moved: false,
                drag_started_on_video: false,
                seen_single_mouse_down: false,
                was_playing_before_single_click: None,
                scrubbing: false,
                scrubbing_volume: false,
                was_playing_before_scrub: false,
                scrub_target_secs: 0.0,
                scrubber_hover_frac: None,
                ab_point_a: None,
                ab_point_b: None,
                info_popover_open: false,
                pointer_over_chrome: false,
                last_activity_at: Instant::now(),
                controls_hidden: false,
                hide_task: None,
                hide_seq: 0,
                seek_badge: None,
                seek_badge_seq: 0,
                seek_badge_task: None,
                status_badge: StatusBadge::None,
                status_badge_seq: 0,
                status_badge_task: None,
                last_width: 0,
                last_height: 0,
                last_duration_secs: 0.0,
                last_current_secs: 0.0,
                pending_frame_polls: PAUSED_POLL_BUDGET,
                audio_poll_task: None,
                fallback_dispatched: false,
            };
            modal.schedule_controls_hide(cx);
            modal
        }

        pub(crate) fn set_theme(&mut self, theme: ChatTheme, cx: &mut Context<Self>) {
            self.theme = theme;
            cx.notify();
        }

        fn is_audio_only(&self) -> bool {
            self.player.metadata().is_audio_only()
        }

        fn schedule_audio_poll(&mut self, cx: &mut Context<Self>) {
            if self.audio_poll_task.is_some() {
                return;
            }
            self.audio_poll_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AUDIO_POLL_INTERVAL).await;
                let _ = this.update(cx, |modal, cx| {
                    modal.audio_poll_task = None;
                    if modal.is_audio_only() && modal.player.is_playing() && !modal.scrubbing {
                        cx.notify();
                    }
                });
            }));
        }

        fn note_activity(&mut self, cx: &mut Context<Self>) {
            self.last_activity_at = Instant::now();
            let was_hidden = self.controls_hidden;
            self.controls_hidden = false;
            self.schedule_controls_hide(cx);
            if was_hidden {
                cx.notify();
            }
        }

        fn schedule_controls_hide(&mut self, cx: &mut Context<Self>) {
            self.hide_seq = self.hide_seq.wrapping_add(1);
            let seq = self.hide_seq;
            self.hide_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(CONTROLS_HIDE_DELAY).await;
                let _ = this.update(cx, |modal, cx| {
                    if modal.hide_seq != seq {
                        return;
                    }
                    if modal.should_auto_hide_controls()
                        && modal.last_activity_at.elapsed() >= CONTROLS_HIDE_DELAY
                    {
                        modal.controls_hidden = true;
                        modal.scrubber_hover_frac = None;
                        cx.notify();
                    }
                });
            }));
        }

        fn should_auto_hide_controls(&self) -> bool {
            !self.is_audio_only()
                && self.player.is_playing()
                && !self.scrubbing
                && !self.scrubbing_volume
                && !self.pointer_over_chrome
                && !self.info_popover_open
        }

        fn flash_status_badge(&mut self, badge: StatusBadge, cx: &mut Context<Self>) {
            self.status_badge = badge;
            self.status_badge_seq = self.status_badge_seq.wrapping_add(1);
            let seq = self.status_badge_seq;
            self.status_badge_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COPIED_BADGE_DURATION).await;
                let _ = this.update(cx, |modal, cx| {
                    if modal.status_badge_seq == seq {
                        modal.status_badge = StatusBadge::None;
                        cx.notify();
                    }
                });
            }));
            cx.notify();
        }

        fn flash_seek_badge(&mut self, delta_secs: f64, cx: &mut Context<Self>) {
            self.seek_badge = Some((format_seek_delta(delta_secs), Instant::now()));
            self.seek_badge_seq = self.seek_badge_seq.wrapping_add(1);
            let seq = self.seek_badge_seq;
            self.seek_badge_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SEEK_BADGE_DURATION).await;
                let _ = this.update(cx, |modal, cx| {
                    if modal.seek_badge_seq == seq {
                        modal.seek_badge = None;
                        cx.notify();
                    }
                });
            }));
        }

        #[allow(clippy::cast_precision_loss)]
        fn natural_size_f32(&self) -> (f32, f32) {
            (
                self.last_width.max(1) as f32,
                self.last_height.max(1) as f32,
            )
        }

        fn stage_size_f32(&self) -> (f32, f32) {
            let bounds = self.stage_bounds.get();
            (f32::from(bounds.size.width), f32::from(bounds.size.height))
        }

        fn current_scale(&self) -> f32 {
            let (stage_w, stage_h) = self.stage_size_f32();
            let (nat_w, nat_h) = self.natural_size_f32();
            match self.zoom_mode {
                VideoZoomMode::Fit => compute_video_fit_scale(stage_w, stage_h, nat_w, nat_h),
                VideoZoomMode::Custom(scale) => scale.clamp(MIN_VIDEO_ZOOM, MAX_VIDEO_ZOOM),
            }
        }

        fn current_video_rect(&self) -> Option<Bounds<Pixels>> {
            if self.is_audio_only() {
                return None;
            }
            let bounds = self.stage_bounds.get();
            let stage_w = f32::from(bounds.size.width);
            let stage_h = f32::from(bounds.size.height);
            if stage_w <= 1.0 || stage_h <= 1.0 || self.last_width == 0 || self.last_height == 0 {
                return None;
            }
            let scale = self.current_scale();
            let (nat_w, nat_h) = self.natural_size_f32();
            let disp_w = nat_w * scale;
            let disp_h = nat_h * scale;
            let clamped = clamp_video_pan(self.pan, disp_w, disp_h, stage_w, stage_h);
            let center_x = f32::from(bounds.origin.x) + stage_w * 0.5 + clamped.0;
            let center_y = f32::from(bounds.origin.y) + stage_h * 0.5 + clamped.1;
            Some(Bounds::new(
                Point::new(px(center_x - disp_w * 0.5), px(center_y - disp_h * 0.5)),
                gpui::size(px(disp_w), px(disp_h)),
            ))
        }

        fn can_pan_with_drag(&self) -> bool {
            if self.is_audio_only() {
                return false;
            }
            let (stage_w, stage_h) = self.stage_size_f32();
            if stage_w <= 1.0 || stage_h <= 1.0 || self.last_width == 0 || self.last_height == 0 {
                return false;
            }
            let scale = self.current_scale();
            let (nat_w, nat_h) = self.natural_size_f32();
            nat_w * scale > stage_w + 1.0 || nat_h * scale > stage_h + 1.0
        }

        pub(crate) fn set_fit(&mut self, cx: &mut Context<Self>) {
            self.zoom_mode = VideoZoomMode::Fit;
            self.pan = (0.0, 0.0);
            cx.notify();
        }

        pub(crate) fn set_actual_size(&mut self, cx: &mut Context<Self>) {
            self.zoom_mode = VideoZoomMode::Custom(1.0);
            self.pan = (0.0, 0.0);
            cx.notify();
        }

        pub(crate) fn zoom_in(&mut self, cx: &mut Context<Self>) {
            self.zoom_by_factor_at(VIDEO_ZOOM_STEP_FACTOR, None, cx);
        }

        pub(crate) fn zoom_out(&mut self, cx: &mut Context<Self>) {
            self.zoom_by_factor_at(1.0 / VIDEO_ZOOM_STEP_FACTOR, None, cx);
        }

        fn zoom_by_factor_at(
            &mut self,
            factor: f32,
            cursor_pos: Option<Point<Pixels>>,
            cx: &mut Context<Self>,
        ) {
            if self.is_audio_only() || !factor.is_finite() || factor <= 0.0 {
                return;
            }
            let old_scale = self.current_scale();
            let new_scale = (old_scale * factor).clamp(MIN_VIDEO_ZOOM, MAX_VIDEO_ZOOM);
            let (stage_w, stage_h) = self.stage_size_f32();
            let (nat_w, nat_h) = self.natural_size_f32();
            let clamped_old_pan = clamp_video_pan(
                self.pan,
                nat_w * old_scale,
                nat_h * old_scale,
                stage_w,
                stage_h,
            );

            let new_pan = if let Some(pos) = cursor_pos
                && stage_w > 1.0
                && stage_h > 1.0
            {
                let bounds = self.stage_bounds.get();
                let center_x = f32::from(bounds.origin.x) + stage_w * 0.5;
                let center_y = f32::from(bounds.origin.y) + stage_h * 0.5;
                let rel = (f32::from(pos.x) - center_x, f32::from(pos.y) - center_y);
                zoom_video_pan_around_cursor(clamped_old_pan, old_scale, new_scale, rel)
            } else {
                let ratio = new_scale / old_scale.max(0.001);
                (clamped_old_pan.0 * ratio, clamped_old_pan.1 * ratio)
            };

            self.zoom_mode = VideoZoomMode::Custom(new_scale);
            self.pan = clamp_video_pan(
                new_pan,
                nat_w * new_scale,
                nat_h * new_scale,
                stage_w,
                stage_h,
            );
            cx.notify();
        }

        fn pan_by(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
            let (stage_w, stage_h) = self.stage_size_f32();
            let scale = self.current_scale();
            let (nat_w, nat_h) = self.natural_size_f32();
            self.pan = clamp_video_pan(
                (self.pan.0 + dx, self.pan.1 + dy),
                nat_w * scale,
                nat_h * scale,
                stage_w,
                stage_h,
            );
            cx.notify();
        }

        fn toggle_double_click_zoom(&mut self, cursor_pos: Point<Pixels>, cx: &mut Context<Self>) {
            let (stage_w, stage_h) = self.stage_size_f32();
            let (nat_w, nat_h) = self.natural_size_f32();
            let fit_scale = compute_video_fit_scale(stage_w, stage_h, nat_w, nat_h);
            if matches!(self.zoom_mode, VideoZoomMode::Fit) {
                let target = if fit_scale < 0.95 {
                    1.0
                } else {
                    (fit_scale * 2.0).min(MAX_VIDEO_ZOOM)
                };
                let factor = target / fit_scale.max(0.001);
                self.zoom_by_factor_at(factor, Some(cursor_pos), cx);
            } else {
                self.set_fit(cx);
            }
        }

        fn handle_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
            cx.stop_propagation();
            if self.is_audio_only() {
                return;
            }
            let zoom_modifier = ev.modifiers.platform || ev.modifiers.control;
            if let ScrollDelta::Pixels(delta) = ev.delta
                && !zoom_modifier
            {
                let dx = f32::from(delta.x);
                let dy = f32::from(delta.y);
                if dx.is_finite() && dy.is_finite() && (dx.abs() >= 0.01 || dy.abs() >= 0.01) {
                    self.pan_by(dx, dy, cx);
                }
                return;
            }
            let dy = match ev.delta {
                ScrollDelta::Lines(delta) => delta.y * 36.0,
                ScrollDelta::Pixels(delta) => f32::from(delta.y),
                ScrollDelta::Pages(delta) => delta.y * 108.0,
            };
            if !dy.is_finite() || dy.abs() < 0.01 {
                return;
            }
            let factor = 1.0035_f32.powf(dy).clamp(0.5, 2.0);
            self.zoom_by_factor_at(factor, Some(ev.position), cx);
        }

        fn handle_pinch(&mut self, ev: &PinchEvent, cx: &mut Context<Self>) {
            cx.stop_propagation();
            if self.is_audio_only() || ev.delta.abs() < 0.0005 {
                return;
            }
            let factor = (1.0 + ev.delta).clamp(0.5, 2.0);
            self.zoom_by_factor_at(factor, Some(ev.position), cx);
        }

        pub(crate) fn pause_playback(&mut self) {
            self.player.pause();
        }

        pub(crate) fn close(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
            self.player.pause();
            if let (Some(win), Some(prev)) = (window, self.previous_focus.take()) {
                win.focus(&prev, cx);
            }
            cx.emit(VideoViewerEvent::Closed);
        }

        fn open_external(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
            self.player.pause();
            if let (Some(win), Some(prev)) = (window, self.previous_focus.take()) {
                win.focus(&prev, cx);
            }
            cx.emit(VideoViewerEvent::OpenWithSystem(self.path.clone()));
        }

        fn reveal_in_file_manager(&mut self, cx: &mut Context<Self>) {
            cx.emit(VideoViewerEvent::RevealInFileManager(self.path.clone()));
        }

        fn copy_path(&mut self, cx: &mut Context<Self>) {
            let text = self.path.to_string_lossy().into_owned();
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                ClipboardItem::new_string(text),
            );
            self.flash_status_badge(StatusBadge::CopiedPath, cx);
        }

        fn capture_frame_png(&self) -> Option<Vec<u8>> {
            let (w, h, rgba) = self.player.capture_current_frame_rgba()?;
            aera_agent_chat::encode_rgba_to_png(w, h, rgba)
        }

        fn copy_frame(&mut self, cx: &mut Context<Self>) {
            if self.is_audio_only() {
                return;
            }
            let Some(png) = self.capture_frame_png() else {
                return;
            };
            let image = Arc::new(Image::from_bytes(ImageFormat::PNG, png));
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                ClipboardItem::new_image(&image),
            );
            self.flash_status_badge(StatusBadge::CopiedFrame, cx);
        }

        fn send_frame_to_chat(&mut self, cx: &mut Context<Self>) {
            if self.is_audio_only() {
                return;
            }
            let Some(png) = self.capture_frame_png() else {
                return;
            };
            cx.emit(VideoViewerEvent::SendFrameToChat(png));
            self.flash_status_badge(StatusBadge::SentToChat, cx);
        }

        fn sync_ab_loop(&mut self) {
            match (self.ab_point_a, self.ab_point_b) {
                (Some(a), Some(b)) if b > a + 0.05 => {
                    self.player.set_ab_loop(Some((a, b)));
                }
                _ => {
                    self.player.set_ab_loop(None);
                }
            }
        }

        fn set_ab_point_a(&mut self, cx: &mut Context<Self>) {
            let cur = self.last_current_secs;
            self.ab_point_a = Some(cur);
            if let Some(b) = self.ab_point_b
                && b <= cur + 0.05
            {
                self.ab_point_b = None;
            }
            self.sync_ab_loop();
            self.note_activity(cx);
            cx.notify();
        }

        fn set_ab_point_b(&mut self, cx: &mut Context<Self>) {
            let cur = self.last_current_secs;
            let a = self.ab_point_a.unwrap_or(0.0);
            if cur > a + 0.05 {
                self.ab_point_a = Some(a);
                self.ab_point_b = Some(cur);
                self.sync_ab_loop();
            }
            self.note_activity(cx);
            cx.notify();
        }

        fn clear_ab_loop(&mut self, cx: &mut Context<Self>) {
            self.ab_point_a = None;
            self.ab_point_b = None;
            self.sync_ab_loop();
            cx.notify();
        }

        fn cycle_ab_button(&mut self, cx: &mut Context<Self>) {
            match (self.ab_point_a, self.ab_point_b) {
                (None, _) => self.set_ab_point_a(cx),
                (Some(_), None) => self.set_ab_point_b(cx),
                (Some(_), Some(_)) => self.clear_ab_loop(cx),
            }
        }

        fn toggle_play_pause(&mut self, cx: &mut Context<Self>) {
            self.player.toggle_play_pause();
            self.pending_frame_polls = PAUSED_POLL_BUDGET;
            self.note_activity(cx);
            cx.notify();
        }

        fn seek_relative(&mut self, delta_secs: f64, cx: &mut Context<Self>) {
            let target = (self.last_current_secs + delta_secs).max(0.0);
            let clamped = if self.last_duration_secs > 0.0 {
                target.min(self.last_duration_secs)
            } else {
                target
            };
            self.player.seek_to_seconds(clamped, true);
            self.last_current_secs = clamped;
            self.pending_frame_polls = PAUSED_POLL_BUDGET;
            self.flash_seek_badge(delta_secs, cx);
            self.note_activity(cx);
            cx.notify();
        }

        fn step_frame(&mut self, count: isize, cx: &mut Context<Self>) {
            self.player.step_by_frames(count);
            self.pending_frame_polls = PAUSED_POLL_BUDGET;
            self.note_activity(cx);
            cx.notify();
        }

        fn cycle_speed(&mut self, cx: &mut Context<Self>) {
            let next = next_playback_rate(self.player.playback_rate());
            self.player.set_playback_rate(next);
            cx.notify();
        }

        fn step_speed(&mut self, delta: isize, cx: &mut Context<Self>) {
            let next = step_playback_rate(self.player.playback_rate(), delta);
            self.player.set_playback_rate(next);
            cx.notify();
        }

        fn toggle_muted(&mut self, cx: &mut Context<Self>) {
            self.player.toggle_muted();
            cx.notify();
        }

        fn step_volume(&mut self, delta: f32, cx: &mut Context<Self>) {
            self.player.step_volume(delta);
            cx.notify();
        }

        fn set_volume_from_pointer(&mut self, pointer_x: Pixels, cx: &mut Context<Self>) {
            let bounds = self.volume_bounds.get();
            #[allow(clippy::cast_possible_truncation)]
            let frac = scrub_fraction_from_x(
                f32::from(pointer_x),
                f32::from(bounds.origin.x),
                f32::from(bounds.size.width),
            ) as f32;
            if frac <= 0.01 {
                self.player.set_volume(0.0);
                self.player.set_muted(true);
            } else {
                self.player.set_volume(frac);
            }
            cx.notify();
        }

        fn toggle_loop(&mut self, cx: &mut Context<Self>) {
            self.player.toggle_loop();
            cx.notify();
        }

        fn scrub_to_pointer(&mut self, pointer_x: Pixels, exact: bool, cx: &mut Context<Self>) {
            let bounds = self.scrubber_bounds.get();
            let frac = scrub_fraction_from_x(
                f32::from(pointer_x),
                f32::from(bounds.origin.x),
                f32::from(bounds.size.width),
            );
            let target = if self.last_duration_secs > 0.0 {
                frac * self.last_duration_secs
            } else {
                0.0
            };
            self.scrub_target_secs = target;
            self.last_current_secs = target;
            self.player.seek_to_seconds(target, exact);
            self.pending_frame_polls = PAUSED_POLL_BUDGET;
            cx.notify();
        }

        fn finish_scrub(&mut self, cx: &mut Context<Self>) {
            if !self.scrubbing {
                return;
            }
            self.scrubbing = false;
            self.player.seek_to_seconds(self.scrub_target_secs, true);
            if self.was_playing_before_scrub {
                self.player.play();
            }
            self.pending_frame_polls = PAUSED_POLL_BUDGET;
            self.note_activity(cx);
            cx.notify();
        }

        fn update_scrubber_hover(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
            let bounds = self.scrubber_bounds.get();
            let w = f32::from(bounds.size.width);
            if w <= 1.0 {
                return;
            }
            let expanded = Bounds::new(
                Point::new(bounds.origin.x, bounds.origin.y - px(6.)),
                gpui::size(bounds.size.width, bounds.size.height + px(12.)),
            );
            let next = if expanded.contains(&pos) {
                #[allow(clippy::cast_possible_truncation)]
                Some(scrub_fraction_from_x(f32::from(pos.x), f32::from(bounds.origin.x), w) as f32)
            } else {
                None
            };
            if next != self.scrubber_hover_frac {
                self.scrubber_hover_frac = next;
                cx.notify();
            }
        }

        fn point_inside_video(&self, pos: Point<Pixels>) -> bool {
            self.current_video_rect()
                .is_some_and(|rect| rect.contains(&pos))
        }

        fn handle_key_down(
            &mut self,
            ev: &KeyDownEvent,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) {
            let mods = ev.keystroke.modifiers;
            if mods.control || mods.alt {
                return;
            }
            if mods.platform {
                match ev.keystroke.key.as_str() {
                    "=" | "+" => {
                        cx.stop_propagation();
                        self.zoom_in(cx);
                    }
                    "-" | "_" => {
                        cx.stop_propagation();
                        self.zoom_out(cx);
                    }
                    "0" => {
                        cx.stop_propagation();
                        self.set_fit(cx);
                    }
                    "c" if mods.shift => {
                        cx.stop_propagation();
                        self.copy_path(cx);
                    }
                    "c" => {
                        cx.stop_propagation();
                        self.copy_frame(cx);
                    }
                    "r" if mods.shift => {
                        cx.stop_propagation();
                        self.reveal_in_file_manager(cx);
                    }
                    _ => {}
                }
                return;
            }
            match ev.keystroke.key.as_str() {
                "escape" => {
                    cx.stop_propagation();
                    if self.info_popover_open {
                        self.info_popover_open = false;
                        cx.notify();
                    } else {
                        self.close(Some(window), cx);
                    }
                }
                "=" | "+" => {
                    cx.stop_propagation();
                    self.zoom_in(cx);
                }
                "-" | "_" => {
                    cx.stop_propagation();
                    self.zoom_out(cx);
                }
                "f" => {
                    cx.stop_propagation();
                    self.set_fit(cx);
                }
                "1" => {
                    cx.stop_propagation();
                    self.set_actual_size(cx);
                }
                "space" | "k" => {
                    cx.stop_propagation();
                    self.toggle_play_pause(cx);
                }
                "left" | "j" => {
                    cx.stop_propagation();
                    let step = adaptive_seek_step_secs(self.last_duration_secs, mods.shift);
                    self.seek_relative(-step, cx);
                }
                "right" | "l" => {
                    cx.stop_propagation();
                    let step = adaptive_seek_step_secs(self.last_duration_secs, mods.shift);
                    self.seek_relative(step, cx);
                }
                "up" => {
                    cx.stop_propagation();
                    self.step_volume(VOLUME_KEY_STEP, cx);
                }
                "down" => {
                    cx.stop_propagation();
                    self.step_volume(-VOLUME_KEY_STEP, cx);
                }
                "," => {
                    cx.stop_propagation();
                    self.step_frame(-1, cx);
                }
                "." => {
                    cx.stop_propagation();
                    self.step_frame(1, cx);
                }
                "i" => {
                    cx.stop_propagation();
                    self.set_ab_point_a(cx);
                }
                "o" => {
                    cx.stop_propagation();
                    self.set_ab_point_b(cx);
                }
                "x" => {
                    cx.stop_propagation();
                    self.clear_ab_loop(cx);
                }
                "m" => {
                    cx.stop_propagation();
                    self.toggle_muted(cx);
                }
                "r" => {
                    cx.stop_propagation();
                    self.toggle_loop(cx);
                }
                "[" => {
                    cx.stop_propagation();
                    self.step_speed(-1, cx);
                }
                "]" => {
                    cx.stop_propagation();
                    self.step_speed(1, cx);
                }
                "0" | "home" => {
                    cx.stop_propagation();
                    self.player.seek_to_seconds(0.0, true);
                    self.last_current_secs = 0.0;
                    self.pending_frame_polls = PAUSED_POLL_BUDGET;
                    self.note_activity(cx);
                    cx.notify();
                }
                _ => {}
            }
        }

        fn toolbar_btn(
            &self,
            id: &'static str,
            label: &'static str,
            width: Pixels,
            active: bool,
            on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut Window, &mut Context<Self>) + 'static,
            cx: &mut Context<Self>,
        ) -> gpui::Stateful<gpui::Div> {
            let t = &self.theme;
            let bg = if active {
                t.control
            } else {
                gpui::transparent_black()
            };
            let fg = if active { t.fg } else { t.text };
            let hover_bg = t.hover;
            div()
                .id(id)
                .w(width)
                .h(px(26.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .bg(bg)
                .text_color(fg)
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(on_click))
                .child(label)
        }

        fn icon_btn(
            &self,
            id: &'static str,
            icon_svg: &'static [u8],
            active: bool,
            on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut Window, &mut Context<Self>) + 'static,
            cx: &mut Context<Self>,
        ) -> gpui::Stateful<gpui::Div> {
            let t = &self.theme;
            let bg = if active {
                t.control
            } else {
                gpui::transparent_black()
            };
            let icon_color = if active { t.accent } else { t.fg };
            let hover_bg = t.hover;
            div()
                .id(id)
                .w(px(28.))
                .h(px(26.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .bg(bg)
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(on_click))
                .child(
                    svg()
                        .data(icon_svg)
                        .size(aera_ui::icon_px(14.))
                        .flex_shrink_0()
                        .text_color(icon_color),
                )
        }

        fn render_info_popover(&self) -> impl IntoElement {
            let t = &self.theme;
            let meta = self.player.metadata();
            let mut rows: Vec<(&'static str, String)> = Vec::new();
            if self.last_width > 0 && self.last_height > 0 {
                rows.push((
                    "Resolution",
                    format!("{} × {}", self.last_width, self.last_height),
                ));
            }
            if let Some(fps) = meta.fps {
                rows.push(("Frame Rate", format!("{fps:.2} fps")));
            }
            if let Some(codec) = &meta.codec {
                rows.push(("Codec", codec.clone()));
            }
            if self.last_duration_secs > 0.0 {
                rows.push((
                    "Duration",
                    format_video_time_for_duration(
                        self.last_duration_secs,
                        self.last_duration_secs,
                    ),
                ));
            }
            if let Some(bps) = meta.bitrate_bps {
                rows.push(("Bitrate", format_bitrate(bps)));
            }
            if let Some(bytes) = meta.file_size_bytes {
                rows.push(("Size", format_file_size(bytes)));
            }
            if meta.rotation_degrees != 0 {
                rows.push(("Rotation", format!("{}°", meta.rotation_degrees)));
            }

            div()
                .id("video-viewer-info-popover")
                .absolute()
                .top(px(54.))
                .right(px(16.))
                .min_w(px(210.))
                .p(px(10.))
                .rounded(px(9.))
                .bg(t.surface_elevated)
                .border_1()
                .border_color(t.border)
                .shadow_md()
                .flex()
                .flex_col()
                .gap(px(5.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(rows.into_iter().map(|(label, value)| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(16.))
                        .text_size(px(11.5))
                        .child(div().text_color(t.muted).child(label))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.fg)
                                .child(value),
                        )
                }))
        }
    }

    impl gpui::Render for VideoViewerModal {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if self.needs_initial_focus {
                self.needs_initial_focus = false;
                self.previous_focus = window.focused(cx);
                window.focus(&self.focus_handle, cx);
            }

            let snap = self.player.poll();
            if snap.width > 0 && snap.height > 0 {
                self.last_width = snap.width;
                self.last_height = snap.height;
            }
            if snap.duration_secs > 0.0 {
                self.last_duration_secs = snap.duration_secs;
            }
            if !self.scrubbing {
                self.last_current_secs = snap.current_secs;
            }

            if snap.status == VideoPlayerStatus::Failed {
                if !self.fallback_dispatched {
                    self.fallback_dispatched = true;
                    let weak = cx.weak_entity();
                    window.on_next_frame(move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.open_external(Some(window), cx);
                        });
                    });
                }
            } else {
                if snap.frame_updated && !snap.is_playing && !self.scrubbing {
                    self.pending_frame_polls = 0;
                } else if self.pending_frame_polls > 0 {
                    self.pending_frame_polls = self.pending_frame_polls.saturating_sub(1);
                }

                let needs_raf = snap.status == VideoPlayerStatus::Loading
                    || (!self.is_audio_only()
                        && (snap.is_playing || self.scrubbing || self.pending_frame_polls > 0));
                if needs_raf {
                    window.request_animation_frame();
                } else if self.is_audio_only() && snap.is_playing && !self.scrubbing {
                    self.schedule_audio_poll(cx);
                }
            }

            let t = &self.theme;
            let is_audio = self.is_audio_only();
            let frame = self.player.current_frame();
            let is_playing = self.player.is_playing();
            let is_muted = self.player.is_muted();
            let volume_level = self.player.effective_volume();
            let volume_svg = if is_muted {
                VOLUME_OFF_SVG
            } else if volume_level <= 0.5 {
                VOLUME_LOW_SVG
            } else {
                VOLUME_HIGH_SVG
            };
            let is_loop = self.player.is_loop_enabled();
            let speed_label = format_playback_rate(self.player.playback_rate());

            let current_secs = if self.scrubbing {
                self.scrub_target_secs
            } else {
                self.last_current_secs
            };
            let duration_secs = self.last_duration_secs;
            #[allow(clippy::cast_possible_truncation)]
            let progress = if duration_secs > 0.0 {
                (current_secs / duration_secs).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };

            let ab_label = match (self.ab_point_a, self.ab_point_b) {
                (None, _) => "A–B",
                (Some(_), None) => "A…",
                (Some(_), Some(_)) => "A–B ✓",
            };
            let ab_active = self.ab_point_a.is_some();
            #[allow(clippy::cast_possible_truncation)]
            let ab_marker_a = (duration_secs > 0.0)
                .then(|| {
                    self.ab_point_a
                        .map(|a| (a / duration_secs).clamp(0.0, 1.0) as f32)
                })
                .flatten();
            #[allow(clippy::cast_possible_truncation)]
            let ab_marker_b = (duration_secs > 0.0)
                .then(|| {
                    self.ab_point_b
                        .map(|b| (b / duration_secs).clamp(0.0, 1.0) as f32)
                })
                .flatten();

            let meta = self.player.metadata();
            let frame_counter = if !is_audio && duration_secs > 0.0 {
                meta.fps.map(|fps| {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let total = ((duration_secs * f64::from(fps)).round() as u64).max(1);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let cur = ((current_secs * f64::from(fps)).round() as u64 + 1).min(total);
                    let digits = (total.ilog10() as usize) + 1;
                    #[allow(clippy::cast_precision_loss)]
                    let width = ((digits * 2 + 1) as f32 * 6.8 + 4.0).max(44.0);
                    (format!("{cur}/{total}"), width)
                })
            } else {
                None
            };

            let info_badge_label: SharedString = if is_audio {
                meta.codec
                    .as_deref()
                    .map_or_else(|| SharedString::new_static("Info"), SharedString::new)
            } else if self.last_width > 0 && self.last_height > 0 {
                SharedString::from(format!("{} × {}", self.last_width, self.last_height))
            } else {
                SharedString::new_static("Info")
            };

            let (stage_w, stage_h) = self.stage_size_f32();
            let has_stage = stage_w > 1.0 && stage_h > 1.0;
            let has_dims = self.last_width > 0 && self.last_height > 0;
            let scale = self.current_scale();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let zoom_pct = (scale * 100.0).round().max(1.0) as u32;
            let (nat_w, nat_h) = self.natural_size_f32();
            let disp_w = nat_w * scale;
            let disp_h = nat_h * scale;
            let clamped_pan = clamp_video_pan(self.pan, disp_w, disp_h, stage_w, stage_h);
            let is_fit = matches!(self.zoom_mode, VideoZoomMode::Fit);
            let is_actual = !is_fit && (scale - 1.0).abs() < 0.005;
            let can_pan = self.can_pan_with_drag();
            let stage_cursor = if self.controls_hidden {
                CursorStyle::Arrow
            } else if self.drag_last.is_some() && can_pan {
                CursorStyle::ClosedHand
            } else if can_pan {
                CursorStyle::OpenHand
            } else {
                CursorStyle::Arrow
            };

            let stage_bounds_cell = self.stage_bounds.clone();
            let weak_for_stage = cx.weak_entity();
            let stage_measure = canvas(
                move |bounds, window, _| {
                    let prev = stage_bounds_cell.get();
                    stage_bounds_cell.set(bounds);
                    if (f32::from(prev.size.width) - f32::from(bounds.size.width)).abs() > 0.5
                        || (f32::from(prev.size.height) - f32::from(bounds.size.height)).abs() > 0.5
                    {
                        let weak = weak_for_stage.clone();
                        window.on_next_frame(move |_, cx| {
                            let _ = weak.update(cx, |_, cx| cx.notify());
                        });
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0();

            let scrubber_bounds_cell = self.scrubber_bounds.clone();
            let scrubber_measure = canvas(
                move |bounds, _, _| {
                    scrubber_bounds_cell.set(bounds);
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0();

            let volume_bounds_cell = self.volume_bounds.clone();
            let volume_measure = canvas(
                move |bounds, _, _| {
                    volume_bounds_cell.set(bounds);
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0();

            let status_feedback = match self.status_badge {
                StatusBadge::None => None,
                StatusBadge::CopiedFrame => Some("Frame copied ✓"),
                StatusBadge::CopiedPath => Some("Path copied ✓"),
                StatusBadge::SentToChat => Some("Sent to chat ✓"),
            };

            let show_chrome = !self.controls_hidden || is_audio || self.info_popover_open;

            let top_toolbar = div()
                .id("video-viewer-toolbar")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .px(px(16.))
                .pt(px(14.))
                .pb(px(8.))
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.pointer_over_chrome = *hovered;
                    if *hovered {
                        this.note_activity(cx);
                    }
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .when_some(status_feedback, |bar, msg| {
                    bar.child(
                        div()
                            .px(px(10.))
                            .h(px(28.))
                            .rounded(px(7.))
                            .bg(t.success_bg)
                            .text_color(t.success)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .flex()
                            .items_center()
                            .child(msg),
                    )
                })
                .child(
                    div()
                        .id("video-viewer-toolbar-pill")
                        .debug_selector(|| "video-viewer-toolbar-pill".to_string())
                        .px(px(6.))
                        .h(px(34.))
                        .rounded(px(9.))
                        .bg(t.surface_elevated)
                        .shadow_md()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .pl(px(6.))
                                .pr(px(2.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.fg)
                                        .child(self.title.clone()),
                                )
                                .child(
                                    div()
                                        .id("video-viewer-info-btn")
                                        .px(px(6.))
                                        .h(px(22.))
                                        .rounded(px(5.))
                                        .flex()
                                        .items_center()
                                        .whitespace_nowrap()
                                        .text_size(px(11.5))
                                        .bg(if self.info_popover_open {
                                            t.control
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .text_color(if self.info_popover_open {
                                            t.fg
                                        } else {
                                            t.muted
                                        })
                                        .cursor(CursorStyle::PointingHand)
                                        .hover({
                                            let hover_bg = t.hover;
                                            move |s| s.bg(hover_bg)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.info_popover_open = !this.info_popover_open;
                                            this.note_activity(cx);
                                            cx.notify();
                                        }))
                                        .child(info_badge_label),
                                ),
                        )
                        .when(!is_audio, |pill| {
                            pill.child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                                .child(self.toolbar_btn(
                                    "video-viewer-zoom-out",
                                    "−",
                                    px(26.),
                                    false,
                                    |this, _, _, cx| this.zoom_out(cx),
                                    cx,
                                ))
                                .child(
                                    div()
                                        .id("video-viewer-zoom-pct")
                                        .w(px(46.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .whitespace_nowrap()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text)
                                        .child(format!("{zoom_pct}%")),
                                )
                                .child(self.toolbar_btn(
                                    "video-viewer-zoom-in",
                                    "+",
                                    px(26.),
                                    false,
                                    |this, _, _, cx| this.zoom_in(cx),
                                    cx,
                                ))
                                .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                                .child(self.toolbar_btn(
                                    "video-viewer-fit",
                                    "Fit",
                                    px(34.),
                                    is_fit,
                                    |this, _, _, cx| this.set_fit(cx),
                                    cx,
                                ))
                                .child(self.toolbar_btn(
                                    "video-viewer-1to1",
                                    "1:1",
                                    px(34.),
                                    is_actual,
                                    |this, _, _, cx| this.set_actual_size(cx),
                                    cx,
                                ))
                        })
                        .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                        .child(
                            div()
                                .id("video-viewer-speed")
                                .px(px(6.))
                                .h(px(26.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .whitespace_nowrap()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if (self.player.playback_rate() - 1.0).abs() > 0.01 {
                                    t.accent
                                } else {
                                    t.text
                                })
                                .cursor(CursorStyle::PointingHand)
                                .hover({
                                    let hover_bg = t.hover;
                                    move |s| s.bg(hover_bg)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| this.cycle_speed(cx)))
                                .child(speed_label),
                        )
                        .child(self.icon_btn(
                            "video-viewer-loop",
                            LOOP_SVG,
                            is_loop,
                            |this, _, _, cx| this.toggle_loop(cx),
                            cx,
                        ))
                        .child(self.toolbar_btn(
                            "video-viewer-ab-loop",
                            ab_label,
                            px(if self.ab_point_b.is_some() { 48. } else { 36. }),
                            ab_active,
                            |this, _, _, cx| this.cycle_ab_button(cx),
                            cx,
                        ))
                        .when(!is_audio, |pill| {
                            pill.child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                                .child(
                                    self.icon_btn(
                                        "video-viewer-copy-frame",
                                        COPY_FRAME_SVG,
                                        self.status_badge == StatusBadge::CopiedFrame,
                                        |this, _, _, cx| this.copy_frame(cx),
                                        cx,
                                    )
                                    .tooltip({
                                        let tip_theme = t.clone();
                                        move |_, cx| {
                                            ViewerTooltip::new("Copy Frame", tip_theme.clone(), cx)
                                        }
                                    }),
                                )
                                .child(
                                    self.icon_btn(
                                        "video-viewer-send-frame",
                                        SEND_CHAT_SVG,
                                        self.status_badge == StatusBadge::SentToChat,
                                        |this, _, _, cx| this.send_frame_to_chat(cx),
                                        cx,
                                    )
                                    .tooltip({
                                        let tip_theme = t.clone();
                                        move |_, cx| {
                                            ViewerTooltip::new(
                                                "Send Frame to Chat",
                                                tip_theme.clone(),
                                                cx,
                                            )
                                        }
                                    }),
                                )
                        })
                        .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                        .child(
                            self.icon_btn(
                                "video-viewer-reveal",
                                FOLDER_SVG,
                                false,
                                |this, _, _, cx| this.reveal_in_file_manager(cx),
                                cx,
                            )
                            .tooltip({
                                let tip_theme = t.clone();
                                move |_, cx| {
                                    ViewerTooltip::new(
                                        reveal_in_file_manager_label(),
                                        tip_theme.clone(),
                                        cx,
                                    )
                                }
                            }),
                        )
                        .child(
                            div()
                                .id("video-viewer-open-external")
                                .px(px(8.))
                                .h(px(26.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .whitespace_nowrap()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .bg(t.control)
                                .text_color(t.fg)
                                .cursor(CursorStyle::PointingHand)
                                .hover({
                                    let hover_bg = t.hover;
                                    move |s| s.bg(hover_bg)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_external(Some(window), cx);
                                }))
                                .child("Open")
                                .child(
                                    svg()
                                        .data(EXTERNAL_OPEN_SVG)
                                        .size(aera_ui::icon_px(12.))
                                        .flex_shrink_0()
                                        .text_color(t.muted),
                                ),
                        )
                        .child(
                            div()
                                .id("video-viewer-close")
                                .w(px(26.))
                                .h(px(26.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.))
                                .text_color(t.muted)
                                .cursor(CursorStyle::PointingHand)
                                .hover({
                                    let hover_bg = t.hover;
                                    let fg = t.fg;
                                    move |s| s.bg(hover_bg).text_color(fg)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close(Some(window), cx);
                                }))
                                .child("✕"),
                        ),
                );

            let media_surface = if is_audio {
                div()
                    .id("audio-viewer-card")
                    .px(px(28.))
                    .py(px(24.))
                    .rounded(px(14.))
                    .bg(t.surface_elevated)
                    .border_1()
                    .border_color(t.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w(px(56.))
                            .h(px(56.))
                            .rounded(px(14.))
                            .bg(t.control)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .data(MUSIC_NOTE_SVG)
                                    .size(aera_ui::icon_px(26.))
                                    .flex_shrink_0()
                                    .text_color(t.accent),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.fg)
                            .child(self.title.clone()),
                    )
                    .when_some(meta.codec.clone(), |col, codec| {
                        let summary = match meta.bitrate_bps {
                            Some(bps) => format!("{codec} • {}", format_bitrate(bps)),
                            None => codec,
                        };
                        col.child(div().text_size(px(12.)).text_color(t.muted).child(summary))
                    })
                    .into_any_element()
            } else {
                match frame {
                    Some(buf) if has_stage && has_dims => div()
                        .id("video-viewer-frame")
                        .relative()
                        .flex_none()
                        .left(px(clamped_pan.0))
                        .top(px(clamped_pan.1))
                        .w(px(disp_w.max(1.0)))
                        .h(px(disp_h.max(1.0)))
                        .overflow_hidden()
                        .cursor(stage_cursor)
                        .child(surface(buf).size_full().object_fit(ObjectFit::Fill))
                        .into_any_element(),
                    Some(buf) => div()
                        .id("video-viewer-frame")
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(surface(buf).size_full().object_fit(ObjectFit::Contain))
                        .into_any_element(),
                    None => div()
                        .px(px(14.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(t.surface_elevated)
                        .text_size(px(12.5))
                        .text_color(t.muted)
                        .child("Loading video…")
                        .into_any_element(),
                }
            };

            let stage = div()
                .id("video-viewer-stage")
                .relative()
                .size_full()
                .overflow_hidden()
                .pt(px(VIDEO_TOP_INSET_PX))
                .pb(px(VIDEO_BOTTOM_INSET_PX))
                .px(px(VIDEO_STAGE_PADDING_PX * 0.5))
                .flex()
                .items_center()
                .justify_center()
                .cursor(stage_cursor)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        if this.info_popover_open {
                            this.info_popover_open = false;
                            cx.notify();
                            return;
                        }
                        if this.is_audio_only() {
                            this.close(Some(window), cx);
                            return;
                        }
                        let on_video = this.point_inside_video(ev.position);
                        if ev.click_count >= 2 {
                            this.drag_start = None;
                            this.drag_last = None;
                            this.drag_moved = false;
                            this.drag_started_on_video = false;
                            if on_video && this.seen_single_mouse_down {
                                if let Some(was_playing) =
                                    this.was_playing_before_single_click.take()
                                {
                                    if was_playing {
                                        this.player.play();
                                    } else {
                                        this.player.pause();
                                    }
                                }
                                this.toggle_double_click_zoom(ev.position, cx);
                            }
                            return;
                        }
                        this.seen_single_mouse_down = true;
                        this.was_playing_before_single_click = Some(this.player.is_playing());
                        this.drag_start = Some(ev.position);
                        this.drag_last = Some(ev.position);
                        this.drag_moved = false;
                        this.drag_started_on_video = on_video;
                        this.note_activity(cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(stage_measure)
                        .child(media_surface),
                );

            let hover_badge = self.scrubber_hover_frac.and_then(|frac| {
                (duration_secs > 0.0).then(|| {
                    let secs = f64::from(frac) * duration_secs;
                    (frac, format_video_time_for_duration(secs, duration_secs))
                })
            });

            let controls_bar = div()
                .id("video-viewer-controls-wrap")
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .px(px(16.))
                .pt(px(8.))
                .pb(px(16.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.pointer_over_chrome = *hovered;
                    if *hovered {
                        this.note_activity(cx);
                    }
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .when_some(self.seek_badge.as_ref(), |wrap, (label, _)| {
                    wrap.child(
                        div()
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .bg(t.surface_elevated)
                            .border_1()
                            .border_color(t.border)
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.fg)
                            .child(label.clone()),
                    )
                })
                .child(
                    div()
                        .id("video-viewer-controls-pill")
                        .w_full()
                        .max_w(px(860.))
                        .h(px(40.))
                        .px(px(8.))
                        .rounded(px(10.))
                        .bg(t.surface_elevated)
                        .shadow_md()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(self.icon_btn(
                            "video-viewer-play-pause",
                            if is_playing { PAUSE_SVG } else { PLAY_SVG },
                            false,
                            |this, _, _, cx| this.toggle_play_pause(cx),
                            cx,
                        ))
                        .child(self.icon_btn(
                            "video-viewer-seek-back",
                            SEEK_BACK_SVG,
                            false,
                            |this, _, _, cx| {
                                let step = adaptive_seek_step_secs(this.last_duration_secs, false);
                                this.seek_relative(-step, cx);
                            },
                            cx,
                        ))
                        .child(self.icon_btn(
                            "video-viewer-seek-fwd",
                            SEEK_FWD_SVG,
                            false,
                            |this, _, _, cx| {
                                let step = adaptive_seek_step_secs(this.last_duration_secs, false);
                                this.seek_relative(step, cx);
                            },
                            cx,
                        ))
                        .child(
                            div()
                                .min_w(px(42.))
                                .text_right()
                                .whitespace_nowrap()
                                .text_size(px(11.5))
                                .text_color(t.text)
                                .child(format_video_time_for_duration(current_secs, duration_secs)),
                        )
                        .child(
                            div()
                                .id("video-viewer-scrubber")
                                .relative()
                                .flex_1()
                                .min_w(px(80.))
                                .h(px(24.))
                                .mx(px(4.))
                                .flex()
                                .items_center()
                                .cursor(CursorStyle::PointingHand)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        window.focus(&this.focus_handle, cx);
                                        this.was_playing_before_scrub = this.player.is_playing();
                                        this.scrubbing = true;
                                        this.player.pause();
                                        this.scrub_to_pointer(ev.position.x, false, cx);
                                    }),
                                )
                                .child(scrubber_measure)
                                .when_some(hover_badge, |bar, (frac, label)| {
                                    bar.child(
                                        div()
                                            .absolute()
                                            .left(gpui::relative(frac))
                                            .top(px(-26.))
                                            .ml(px(-22.))
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .bg(t.surface_elevated)
                                            .border_1()
                                            .border_color(t.border)
                                            .shadow_sm()
                                            .text_size(px(10.5))
                                            .text_color(t.fg)
                                            .whitespace_nowrap()
                                            .child(label),
                                    )
                                })
                                .child(
                                    div()
                                        .relative()
                                        .w_full()
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(t.border)
                                        .overflow_hidden()
                                        .when_some(
                                            ab_marker_a.zip(ab_marker_b),
                                            |track, (fa, fb)| {
                                                let width = (fb - fa).max(0.0);
                                                track.child(
                                                    div()
                                                        .absolute()
                                                        .top_0()
                                                        .bottom_0()
                                                        .left(gpui::relative(fa))
                                                        .w(gpui::relative(width))
                                                        .bg(t.accent.opacity(0.35)),
                                                )
                                            },
                                        )
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(progress))
                                                .rounded(px(2.))
                                                .bg(t.accent),
                                        ),
                                )
                                .when_some(ab_marker_a, |bar, fa| {
                                    bar.child(
                                        div()
                                            .absolute()
                                            .left(gpui::relative(fa))
                                            .ml(px(-1.))
                                            .w(px(2.))
                                            .h(px(10.))
                                            .rounded(px(1.))
                                            .bg(t.accent),
                                    )
                                })
                                .when_some(ab_marker_b, |bar, fb| {
                                    bar.child(
                                        div()
                                            .absolute()
                                            .left(gpui::relative(fb))
                                            .ml(px(-1.))
                                            .w(px(2.))
                                            .h(px(10.))
                                            .rounded(px(1.))
                                            .bg(t.accent),
                                    )
                                })
                                .child(
                                    div()
                                        .absolute()
                                        .left(gpui::relative(progress))
                                        .ml(px(-5.))
                                        .w(px(10.))
                                        .h(px(10.))
                                        .rounded(px(5.))
                                        .bg(t.fg)
                                        .shadow_sm(),
                                ),
                        )
                        .child(
                            div()
                                .min_w(px(42.))
                                .whitespace_nowrap()
                                .text_size(px(11.5))
                                .text_color(t.muted)
                                .child(format_video_time_for_duration(
                                    duration_secs,
                                    duration_secs,
                                )),
                        )
                        .when(!is_audio, |pill| {
                            pill.child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                                .child(self.icon_btn(
                                    "video-viewer-step-back",
                                    STEP_BACK_SVG,
                                    false,
                                    |this, _, _, cx| this.step_frame(-1, cx),
                                    cx,
                                ))
                                .when_some(frame_counter, |row, (counter, width)| {
                                    row.child(
                                        div()
                                            .w(px(width))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .whitespace_nowrap()
                                            .text_size(px(11.))
                                            .text_color(t.muted)
                                            .child(counter),
                                    )
                                })
                                .child(self.icon_btn(
                                    "video-viewer-step-fwd",
                                    STEP_FWD_SVG,
                                    false,
                                    |this, _, _, cx| this.step_frame(1, cx),
                                    cx,
                                ))
                        })
                        .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                        .child(self.icon_btn(
                            "video-viewer-mute",
                            volume_svg,
                            is_muted,
                            |this, _, _, cx| this.toggle_muted(cx),
                            cx,
                        ))
                        .child(
                            div()
                                .id("video-viewer-volume-slider")
                                .relative()
                                .w(px(58.))
                                .h(px(24.))
                                .mr(px(4.))
                                .flex()
                                .items_center()
                                .cursor(CursorStyle::PointingHand)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        window.focus(&this.focus_handle, cx);
                                        this.scrubbing_volume = true;
                                        this.set_volume_from_pointer(ev.position.x, cx);
                                    }),
                                )
                                .child(volume_measure)
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(t.border)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(volume_level))
                                                .rounded(px(2.))
                                                .bg(if is_muted { t.muted } else { t.fg }),
                                        ),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(gpui::relative(volume_level))
                                        .ml(px(-4.))
                                        .w(px(8.))
                                        .h(px(8.))
                                        .rounded(px(4.))
                                        .bg(t.fg)
                                        .shadow_sm(),
                                ),
                        ),
                );

            div()
                .id("video-viewer-modal")
                .debug_selector(|| "video-viewer-modal".to_string())
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(&self.focus_handle)
                .key_context("VideoViewer")
                .bg(rgba(0x0A0B0DE0))
                .capture_key_down(cx.listener(Self::handle_key_down))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                    this.handle_scroll(ev, cx);
                }))
                .on_pinch(cx.listener(|this, ev: &PinchEvent, _, cx| {
                    this.handle_pinch(ev, cx);
                }))
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                    this.note_activity(cx);
                    if this.scrubbing {
                        cx.stop_propagation();
                        this.scrub_to_pointer(ev.position.x, false, cx);
                    } else if this.scrubbing_volume {
                        cx.stop_propagation();
                        this.set_volume_from_pointer(ev.position.x, cx);
                    } else if let Some(last) = this.drag_last {
                        if let Some(start) = this.drag_start
                            && !this.drag_moved
                        {
                            let ddx = f32::from(ev.position.x - start.x);
                            let ddy = f32::from(ev.position.y - start.y);
                            if ddx * ddx + ddy * ddy > DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
                                this.drag_moved = true;
                            }
                        }
                        let dx = f32::from(ev.position.x - last.x);
                        let dy = f32::from(ev.position.y - last.y);
                        this.drag_last = Some(ev.position);
                        if this.drag_started_on_video || this.can_pan_with_drag() {
                            this.pan_by(dx, dy, cx);
                        }
                    } else {
                        this.update_scrubber_hover(ev.position, cx);
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                        if this.scrubbing {
                            cx.stop_propagation();
                            this.finish_scrub(cx);
                        } else if this.scrubbing_volume {
                            cx.stop_propagation();
                            this.scrubbing_volume = false;
                            this.note_activity(cx);
                        } else if this.drag_start.is_some() {
                            cx.stop_propagation();
                            let moved = this.drag_moved;
                            let on_video = this.drag_started_on_video;
                            this.drag_start = None;
                            this.drag_last = None;
                            this.drag_moved = false;
                            this.drag_started_on_video = false;
                            if ev.click_count <= 1 && !moved {
                                if on_video {
                                    this.toggle_play_pause(cx);
                                } else {
                                    this.close(Some(window), cx);
                                }
                            } else {
                                cx.notify();
                            }
                        }
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        if this.scrubbing {
                            this.finish_scrub(cx);
                        }
                        this.scrubbing_volume = false;
                        this.drag_start = None;
                        this.drag_last = None;
                        this.drag_moved = false;
                        this.drag_started_on_video = false;
                        this.scrubber_hover_frac = None;
                        cx.notify();
                    }),
                )
                .child(stage)
                .when(show_chrome, |root| root.child(top_toolbar))
                .when(show_chrome, |root| root.child(controls_bar))
                .when(self.info_popover_open, |root| {
                    root.child(self.render_info_popover())
                })
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use macos_modal::{VideoViewerEvent, VideoViewerModal};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_seek_step_defaults_to_3s_and_scales_down_for_short_clips() {
        assert!((adaptive_seek_step_secs(60.0, false) - 3.0).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(24.0, false) - 3.0).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(18.0, false) - 2.0).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(10.0, false) - 1.0).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(5.0, false) - 0.5).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(2.5, false) - 0.25).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(0.8, false) - 0.1).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(0.0, false) - 3.0).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(f64::NAN, false) - 3.0).abs() < 1e-6);

        assert!((adaptive_seek_step_secs(60.0, true) - 1.0).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(5.0, true) - (0.5 / 3.0)).abs() < 1e-6);
        assert!((adaptive_seek_step_secs(0.5, true) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn format_helpers_cover_time_size_bitrate_and_seek_delta() {
        assert_eq!(format_video_time(0.0), "0:00");
        assert_eq!(format_video_time(-5.0), "0:00");
        assert_eq!(format_video_time(f64::NAN), "0:00");
        assert_eq!(format_video_time(f64::INFINITY), "0:00");
        assert_eq!(format_video_time(9.9), "0:09");
        assert_eq!(format_video_time(65.2), "1:05");
        assert_eq!(format_video_time(3661.0), "1:01:01");

        assert_eq!(format_video_time_for_duration(2.45, 5.0), "0:02.4");
        assert_eq!(format_video_time_for_duration(2.45, 15.0), "0:02");

        assert_eq!(format_seek_delta(3.0), "+3s");
        assert_eq!(format_seek_delta(-0.5), "−0.5s");
        assert_eq!(format_seek_delta(-0.25), "−0.25s");

        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bitrate(320_000), "320 kbps");
        assert_eq!(format_bitrate(8_500_000), "8.5 Mbps");
    }

    #[test]
    fn playback_rate_cycle_and_step_behave_consistently() {
        assert_eq!(format_playback_rate(0.25), "0.25×");
        assert_eq!(format_playback_rate(0.5), "0.5×");
        assert_eq!(format_playback_rate(1.0), "1×");
        assert_eq!(format_playback_rate(1.5), "1.5×");
        assert_eq!(format_playback_rate(2.0), "2×");

        assert!((next_playback_rate(1.0) - 1.5).abs() < 1e-4);
        assert!((next_playback_rate(2.0) - 0.25).abs() < 1e-4);
        assert!((step_playback_rate(1.0, -1) - 0.5).abs() < 1e-4);
        assert!((step_playback_rate(0.25, -1) - 0.25).abs() < 1e-4);
        assert!((step_playback_rate(2.0, 1) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn scrub_fraction_clamps_and_guards_non_finite() {
        assert!((scrub_fraction_from_x(150.0, 100.0, 200.0) - 0.25).abs() < 1e-6);
        assert!((scrub_fraction_from_x(50.0, 100.0, 200.0) - 0.0).abs() < 1e-6);
        assert!((scrub_fraction_from_x(500.0, 100.0, 200.0) - 1.0).abs() < 1e-6);
        assert!((scrub_fraction_from_x(f32::NAN, 100.0, 200.0) - 0.0).abs() < 1e-6);
        assert!((scrub_fraction_from_x(150.0, 100.0, 0.0) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn video_zoom_and_pan_math_clamps_and_tracks_cursor() {
        let fit = compute_video_fit_scale(1000.0, 600.0, 2000.0, 1000.0);
        assert!((fit - 0.5).abs() < 1e-4);
        // Fit must never upscale smaller videos past 100%.
        let capped = compute_video_fit_scale(1600.0, 900.0, 1280.0, 720.0);
        assert!((capped - 1.0).abs() < 1e-4);
        assert!((compute_video_fit_scale(f32::NAN, 600.0, 1920.0, 1080.0) - 1.0).abs() < 1e-6);

        assert_eq!(
            clamp_video_pan((100.0, -50.0), 800.0, 450.0, 1000.0, 600.0),
            (0.0, 0.0)
        );
        let clamped = clamp_video_pan((5000.0, -5000.0), 2000.0, 1200.0, 1000.0, 600.0);
        assert!((clamped.0 - 524.0).abs() < 1e-3);
        assert!((clamped.1 - (-324.0)).abs() < 1e-3);
        assert_eq!(
            clamp_video_pan((f32::NAN, 10.0), 2000.0, 1200.0, 1000.0, 600.0),
            (0.0, 0.0)
        );

        let p = zoom_video_pan_around_cursor((0.0, 0.0), 1.0, 2.0, (100.0, -50.0));
        assert!((p.0 - (-100.0)).abs() < 1e-4);
        assert!((p.1 - 50.0).abs() < 1e-4);
    }
}
