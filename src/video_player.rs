//! Native macOS zero-copy video and audio playback backend powered by `AVFoundation` + `CoreVideo`.
//!
//! Decodes video frames directly into `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange` `CVPixelBuffer`
//! surfaces suitable for `gpui::surface` without adding external libraries or increasing binary size.

#![cfg(target_os = "macos")]
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aera_agent_chat::{
    InlineVideoBackend, InlineVideoPlayer, InlineVideoPlayerStatus, InlineVideoProbeResult,
    InlineVideoSnapshot,
};
use gpui::{AnyElement, ObjectFit, prelude::*, surface};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{Encode, Encoding, RefEncode, msg_send};
use objc2_core_foundation::{CFRetained, CFString, CGPoint, CGRect, CGSize};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferGetWidthOfPlane,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVReturnSuccess,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMFormatDescriptionGetMediaSubType(desc: *const AnyObject) -> u32;
}

#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {
    fn CACurrentMediaTime() -> f64;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetRetainCount(cf: *const c_void) -> isize;
}

#[repr(C)]
struct CGImage {
    _opaque: [u8; 0],
}

// SAFETY: `CGImageRef` is an opaque CoreGraphics pointer with Objective-C encoding `^{CGImage=}`.
unsafe impl RefEncode for CGImage {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: *const CGImage) -> usize;
    fn CGImageGetHeight(image: *const CGImage) -> usize;
    fn CGImageRelease(image: *const CGImage);
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextDrawImage(ctx: *mut c_void, rect: CGRect, image: *const CGImage);
    fn CGContextRelease(ctx: *mut c_void);
}

/// `kCGImageAlphaPremultipliedFirst (2) | kCGImageByteOrder32Little (2 << 12)`:
/// little-endian `ARGB32` in memory is `[B, G, R, A]` (native GPUI `RenderImage` BGRA8).
const CG_BITMAP_INFO_BGRA8_PREMULTIPLIED: u32 = 2 | (2 << 12);
const INLINE_VIDEO_POSTER_MAX_W: f64 = 880.0;
const INLINE_VIDEO_POSTER_MAX_H: f64 = 560.0;

const CM_TIME_FLAG_VALID: u32 = 1 << 0;
const CM_TIME_FLAG_POSITIVE_INFINITY: u32 = 1 << 2;
const CM_TIME_FLAG_NEGATIVE_INFINITY: u32 = 1 << 3;
const CM_TIME_FLAG_INDEFINITE: u32 = 1 << 4;
const CM_TIME_FLAG_IMPLIED_MASK: u32 =
    CM_TIME_FLAG_POSITIVE_INFINITY | CM_TIME_FLAG_NEGATIVE_INFINITY | CM_TIME_FLAG_INDEFINITE;

const AV_PLAYER_ITEM_STATUS_READY_TO_PLAY: isize = 1;
const AV_PLAYER_ITEM_STATUS_FAILED: isize = 2;
const AV_PLAYER_ACTION_AT_ITEM_END_PAUSE: isize = 1;

/// C-ABI layout matching Apple's `<CoreMedia/CMTime.h>` `CMTime`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CMTime {
    pub(crate) value: i64,
    pub(crate) timescale: i32,
    pub(crate) flags: u32,
    pub(crate) epoch: i64,
}

impl CMTime {
    pub(crate) const ZERO: Self = Self {
        value: 0,
        timescale: 1,
        flags: CM_TIME_FLAG_VALID,
        epoch: 0,
    };

    pub(crate) const POSITIVE_INFINITY: Self = Self {
        value: 0,
        timescale: 0,
        flags: CM_TIME_FLAG_VALID | CM_TIME_FLAG_POSITIVE_INFINITY,
        epoch: 0,
    };

    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn from_seconds(seconds: f64) -> Self {
        const MAX_SECONDS: f64 = 1e12;
        let clamped = if seconds.is_finite() {
            seconds.clamp(0.0, MAX_SECONDS)
        } else {
            0.0
        };
        let timescale: i32 = 600;
        let value = (clamped * f64::from(timescale)).round() as i64;
        Self {
            value,
            timescale,
            flags: CM_TIME_FLAG_VALID,
            epoch: 0,
        }
    }

    #[must_use]
    pub(crate) fn is_numeric(self) -> bool {
        (self.flags & (CM_TIME_FLAG_VALID | CM_TIME_FLAG_IMPLIED_MASK)) == CM_TIME_FLAG_VALID
            && self.timescale > 0
    }

    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn to_seconds(self) -> Option<f64> {
        if !self.is_numeric() {
            return None;
        }
        let secs = self.value as f64 / f64::from(self.timescale);
        secs.is_finite().then_some(secs.max(0.0))
    }
}

// SAFETY: `CMTime` is `#[repr(C)]` with fields `(i64, i32, u32, i64)` matching CoreMedia's
// anonymous `typedef struct { CMTimeValue; CMTimeScale; CMTimeFlags; CMTimeEpoch; } CMTime`.
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}

// SAFETY: Pointer encoding for `&CMTime` / `*mut CMTime`.
unsafe impl RefEncode for CMTime {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

/// C-ABI layout matching Apple's `<CoreGraphics/CGAffineTransform.h>` `CGAffineTransform`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGAffineTransform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

// SAFETY: Matches Apple's `struct CGAffineTransform { CGFloat a, b, c, d, tx, ty; }`.
unsafe impl Encode for CGAffineTransform {
    const ENCODING: Encoding = Encoding::Struct(
        "CGAffineTransform",
        &[
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
        ],
    );
}

/// Extracts clockwise rotation in degrees (`0`, `90`, `180`, `270`) from a video track transform.
#[must_use]
pub(crate) fn rotation_degrees_from_transform(a: f64, b: f64, c: f64, d: f64) -> u16 {
    if !a.is_finite() || !b.is_finite() || !c.is_finite() || !d.is_finite() {
        return 0;
    }
    let angle = b.atan2(a).to_degrees();
    #[allow(clippy::cast_possible_truncation)]
    let normalized = ((angle / 90.0).round() as i32).rem_euclid(4);
    match normalized {
        1 => 90,
        2 => 180,
        3 => 270,
        _ => 0,
    }
}

/// Converts a `CoreMedia` four-character code (`avc1`, `hvc1`, `mp4a`, etc.) into a display name.
#[must_use]
pub(crate) fn format_fourcc(code: u32) -> String {
    let bytes = code.to_be_bytes();
    let raw: String = bytes
        .iter()
        .copied()
        .filter(u8::is_ascii_graphic)
        .map(char::from)
        .collect();
    match raw.to_ascii_lowercase().as_str() {
        "avc1" | "avc3" => "H.264".to_string(),
        "hvc1" | "hev1" => "HEVC (H.265)".to_string(),
        "av01" => "AV1".to_string(),
        "vp09" => "VP9".to_string(),
        "ap4h" | "apcn" | "apch" | "apcs" | "apco" => "ProRes".to_string(),
        "mp4a" => "AAC".to_string(),
        ".mp3" | "mp3" => "MP3".to_string(),
        "lpcm" => "PCM".to_string(),
        "flac" => "FLAC".to_string(),
        "alac" => "ALAC".to_string(),
        "opus" => "Opus".to_string(),
        _ if !raw.is_empty() => raw,
        _ => format!("{code:#010x}"),
    }
}

/// Session-persisted playback preferences shared across video/audio viewer openings.
#[derive(Clone, Copy, Debug)]
struct VideoPlaybackPrefs {
    volume: f32,
    muted: bool,
    loop_enabled: bool,
    playback_rate: f32,
}

impl Default for VideoPlaybackPrefs {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
            loop_enabled: false,
            playback_rate: 1.0,
        }
    }
}

static SHARED_PREFS: Mutex<VideoPlaybackPrefs> = Mutex::new(VideoPlaybackPrefs {
    volume: 1.0,
    muted: false,
    loop_enabled: false,
    playback_rate: 1.0,
});

fn read_prefs() -> VideoPlaybackPrefs {
    SHARED_PREFS.lock().map_or_else(|e| *e.into_inner(), |g| *g)
}

fn update_prefs(f: impl FnOnce(&mut VideoPlaybackPrefs)) {
    if let Ok(mut guard) = SHARED_PREFS.lock() {
        f(&mut guard);
    }
}

/// Media metadata extracted from the local file and `AVURLAsset` tracks.
#[derive(Clone, Debug, Default)]
pub(crate) struct VideoMetadata {
    pub(crate) fps: Option<f32>,
    pub(crate) bitrate_bps: Option<u64>,
    pub(crate) codec: Option<String>,
    pub(crate) file_size_bytes: Option<u64>,
    pub(crate) rotation_degrees: u16,
    pub(crate) has_video: bool,
    pub(crate) has_audio: bool,
}

impl VideoMetadata {
    #[must_use]
    pub(crate) fn is_audio_only(&self) -> bool {
        self.has_audio && !self.has_video
    }
}

/// High-level readiness state of [`MacVideoPlayer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoPlayerStatus {
    Loading,
    Ready,
    Failed,
}

/// Snapshot of playback state returned by [`MacVideoPlayer::poll`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct VideoPlaybackSnapshot {
    pub(crate) status: VideoPlayerStatus,
    pub(crate) current_secs: f64,
    pub(crate) duration_secs: f64,
    pub(crate) is_playing: bool,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) frame_updated: bool,
}

/// Converts a full-range bi-planar NV12 (`420f`) frame to tightly packed `RGBA8`, applying
/// clockwise rotation (`0`, `90`, `180`, `270`).
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_arguments
)]
pub(crate) fn nv12_full_range_to_rgba(
    y_plane: &[u8],
    y_stride: usize,
    uv_plane: &[u8],
    uv_stride: usize,
    src_w: usize,
    src_h: usize,
    rotation_degrees: u16,
) -> Option<(u32, u32, Vec<u8>)> {
    if src_w == 0 || src_h == 0 || y_stride < src_w {
        return None;
    }
    let y_needed = (src_h - 1).checked_mul(y_stride)?.checked_add(src_w)?;
    let uv_h = src_h.div_ceil(2);
    let uv_w_bytes = src_w.div_ceil(2).checked_mul(2)?;
    if uv_stride < uv_w_bytes {
        return None;
    }
    let uv_needed = (uv_h - 1).checked_mul(uv_stride)?.checked_add(uv_w_bytes)?;
    if y_plane.len() < y_needed || uv_plane.len() < uv_needed {
        return None;
    }

    let (dst_w, dst_h) = match rotation_degrees {
        90 | 270 => (src_h, src_w),
        _ => (src_w, src_h),
    };
    let out_len = dst_w.checked_mul(dst_h)?.checked_mul(4)?;
    let mut out = vec![255u8; out_len];

    for sy in 0..src_h {
        let y_row = sy * y_stride;
        let uv_row = (sy / 2) * uv_stride;
        for sx in 0..src_w {
            let y_val = f32::from(y_plane[y_row + sx]);
            let uv_idx = uv_row + (sx / 2) * 2;
            let cb = f32::from(uv_plane[uv_idx]) - 128.0;
            let cr = f32::from(uv_plane[uv_idx + 1]) - 128.0;

            // BT.709 full-range conversion (matches modern macOS AVFoundation output).
            let r = (y_val + 1.5748 * cr).round().clamp(0.0, 255.0) as u8;
            let g = (y_val - 0.1873 * cb - 0.4681 * cr)
                .round()
                .clamp(0.0, 255.0) as u8;
            let b = (y_val + 1.8556 * cb).round().clamp(0.0, 255.0) as u8;

            let (dx, dy) = match rotation_degrees {
                90 => (src_h - 1 - sy, sx),
                180 => (src_w - 1 - sx, src_h - 1 - sy),
                270 => (sy, src_w - 1 - sx),
                _ => (sx, sy),
            };
            let dst_idx = (dy * dst_w + dx) * 4;
            out[dst_idx] = r;
            out[dst_idx + 1] = g;
            out[dst_idx + 2] = b;
            out[dst_idx + 3] = 255;
        }
    }

    Some((u32::try_from(dst_w).ok()?, u32::try_from(dst_h).ok()?, out))
}

/// Creates or reuses an IOSurface-backed `420f` `CVPixelBuffer` and fills it with the
/// rotated frame for upright Metal display, avoiding per-frame buffer allocations.
fn rotate_nv12_pixel_buffer(
    src: &CVPixelBuffer,
    rotation_degrees: u16,
    slot: &mut Option<CFRetained<CVPixelBuffer>>,
) -> Option<CFRetained<CVPixelBuffer>> {
    if !matches!(rotation_degrees, 90 | 180 | 270) {
        return None;
    }
    let src_w = CVPixelBufferGetWidth(src);
    let src_h = CVPixelBufferGetHeight(src);
    if src_w < 2 || src_h < 2 {
        return None;
    }
    let (dst_w, dst_h) = match rotation_degrees {
        90 | 270 => (src_h, src_w),
        _ => (src_w, src_h),
    };

    let needs_alloc = slot.as_ref().is_none_or(|existing| {
        // SAFETY: `existing` is a valid retained CoreFoundation `CVPixelBufferRef`.
        let retain_count = unsafe { CFGetRetainCount(ptr::from_ref(&**existing).cast::<c_void>()) };
        retain_count > 1
            || CVPixelBufferGetWidth(existing) != dst_w
            || CVPixelBufferGetHeight(existing) != dst_h
            || CVPixelBufferGetPixelFormatType(existing)
                != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
    });
    if needs_alloc {
        let fmt_key = cf_string_as_ns_string(unsafe { kCVPixelBufferPixelFormatTypeKey });
        let metal_key = cf_string_as_ns_string(unsafe { kCVPixelBufferMetalCompatibilityKey });
        let io_key = cf_string_as_ns_string(unsafe { kCVPixelBufferIOSurfacePropertiesKey });
        let fmt_val =
            NSNumber::numberWithUnsignedInt(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        let metal_val = NSNumber::numberWithBool(true);
        let io_val: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
        let keys: [&NSString; 3] = [fmt_key, metal_key, io_key];
        let vals: [&AnyObject; 3] = [fmt_val.as_ref(), metal_val.as_ref(), io_val.as_ref()];
        let attrs = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &vals);
        let attrs_cf: &objc2_core_foundation::CFDictionary =
            // SAFETY: `NSDictionary` is toll-free bridged to `CFDictionary`.
            unsafe { &*ptr::from_ref(&*attrs).cast::<objc2_core_foundation::CFDictionary>() };

        let mut raw_dst: *mut CVPixelBuffer = ptr::null_mut();
        // SAFETY: Output pointer is writable and `attrs_cf` is a valid CoreVideo attribute dictionary.
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                dst_w,
                dst_h,
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                Some(attrs_cf),
                NonNull::from(&mut raw_dst),
            )
        };
        if status != kCVReturnSuccess {
            return None;
        }
        let dst_nn = NonNull::new(raw_dst)?;
        // SAFETY: Successful `CVPixelBufferCreate` transfers ownership of a non-null buffer.
        *slot = Some(unsafe { CFRetained::from_raw(dst_nn) });
    }
    let dst = slot.as_ref()?;

    // SAFETY: Lock source read-only and destination writable for CPU plane copy.
    if unsafe { CVPixelBufferLockBaseAddress(src, CVPixelBufferLockFlags::ReadOnly) }
        != kCVReturnSuccess
    {
        return None;
    }
    if unsafe { CVPixelBufferLockBaseAddress(dst, CVPixelBufferLockFlags::empty()) }
        != kCVReturnSuccess
    {
        // SAFETY: Source lock succeeded above.
        unsafe {
            let _ = CVPixelBufferUnlockBaseAddress(src, CVPixelBufferLockFlags::ReadOnly);
        }
        return None;
    }

    let copy_ok = {
        let src_y = CVPixelBufferGetBaseAddressOfPlane(src, 0).cast::<u8>();
        let dst_y = CVPixelBufferGetBaseAddressOfPlane(dst, 0).cast::<u8>();
        let src_uv = CVPixelBufferGetBaseAddressOfPlane(src, 1).cast::<u8>();
        let dst_uv = CVPixelBufferGetBaseAddressOfPlane(dst, 1).cast::<u8>();

        if src_y.is_null() || dst_y.is_null() || src_uv.is_null() || dst_uv.is_null() {
            false
        } else {
            let src_y_w = CVPixelBufferGetWidthOfPlane(src, 0).min(src_w);
            let src_y_h = CVPixelBufferGetHeightOfPlane(src, 0).min(src_h);
            let dst_y_w = CVPixelBufferGetWidthOfPlane(dst, 0).min(dst_w);
            let dst_y_h = CVPixelBufferGetHeightOfPlane(dst, 0).min(dst_h);
            let src_y_stride = CVPixelBufferGetBytesPerRowOfPlane(src, 0);
            let dst_y_stride = CVPixelBufferGetBytesPerRowOfPlane(dst, 0);
            let src_uv_w = CVPixelBufferGetWidthOfPlane(src, 1);
            let src_uv_h = CVPixelBufferGetHeightOfPlane(src, 1);
            let dst_uv_w = CVPixelBufferGetWidthOfPlane(dst, 1);
            let dst_uv_h = CVPixelBufferGetHeightOfPlane(dst, 1);
            let src_uv_stride = CVPixelBufferGetBytesPerRowOfPlane(src, 1);
            let dst_uv_stride = CVPixelBufferGetBytesPerRowOfPlane(dst, 1);

            let valid_strides = src_y_stride >= src_y_w
                && dst_y_stride >= dst_y_w
                && src_uv_w.checked_mul(2).is_some_and(|b| src_uv_stride >= b)
                && dst_uv_w.checked_mul(2).is_some_and(|b| dst_uv_stride >= b);

            if valid_strides {
                // SAFETY: Both buffers are locked, strides cover plane widths, UV pairs are
                // copied byte-by-byte (no alignment requirement), and indices stay within bounds.
                unsafe {
                    for sy in 0..src_y_h {
                        for sx in 0..src_y_w {
                            let (dx, dy) = match rotation_degrees {
                                90 => (src_y_h - 1 - sy, sx),
                                180 => (src_y_w - 1 - sx, src_y_h - 1 - sy),
                                270 => (sy, src_y_w - 1 - sx),
                                _ => (sx, sy),
                            };
                            if dx < dst_y_w && dy < dst_y_h {
                                *dst_y.add(dy * dst_y_stride + dx) =
                                    *src_y.add(sy * src_y_stride + sx);
                            }
                        }
                    }
                    for sy in 0..src_uv_h {
                        for sx in 0..src_uv_w {
                            let (dx, dy) = match rotation_degrees {
                                90 => (src_uv_h - 1 - sy, sx),
                                180 => (src_uv_w - 1 - sx, src_uv_h - 1 - sy),
                                270 => (sy, src_uv_w - 1 - sx),
                                _ => (sx, sy),
                            };
                            if dx < dst_uv_w && dy < dst_uv_h {
                                let src_off = sy * src_uv_stride + sx * 2;
                                let dst_off = dy * dst_uv_stride + dx * 2;
                                *dst_uv.add(dst_off) = *src_uv.add(src_off);
                                *dst_uv.add(dst_off + 1) = *src_uv.add(src_off + 1);
                            }
                        }
                    }
                }
                true
            } else {
                false
            }
        }
    };

    // SAFETY: Both locks succeeded above.
    unsafe {
        let _ = CVPixelBufferUnlockBaseAddress(dst, CVPixelBufferLockFlags::empty());
        let _ = CVPixelBufferUnlockBaseAddress(src, CVPixelBufferLockFlags::ReadOnly);
    }

    copy_ok.then(|| dst.clone())
}

/// Native macOS `AVPlayer` + `AVPlayerItemVideoOutput` wrapper.
pub(crate) struct MacVideoPlayer {
    player: Retained<AnyObject>,
    item: Retained<AnyObject>,
    video_output: Retained<AnyObject>,
    current_frame: Option<CFRetained<CVPixelBuffer>>,
    /// Unrotated source buffer kept for frame capture when rotation is applied during display.
    raw_frame: Option<CFRetained<CVPixelBuffer>>,
    /// Triple-buffered reusable surfaces for rotated frames to avoid per-frame allocations
    /// and prevent overwriting an `IOSurface` still in flight on Metal.
    rotated_pool: [Option<CFRetained<CVPixelBuffer>>; 3],
    rotated_pool_idx: usize,
    metadata: VideoMetadata,
    width: u32,
    height: u32,
    duration_secs: f64,
    current_secs: f64,
    playback_rate: f32,
    playing_intent: bool,
    ended: bool,
    muted: bool,
    volume: f32,
    last_nonzero_volume: f32,
    loop_enabled: bool,
    ab_loop: Option<(f64, f64)>,
    verified_tracks: bool,
    failed: bool,
    pending_seek: Option<(f64, Instant)>,
}

impl std::fmt::Debug for MacVideoPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacVideoPlayer")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("duration_secs", &self.duration_secs)
            .field("current_secs", &self.current_secs)
            .field("playback_rate", &self.playback_rate)
            .field("playing_intent", &self.playing_intent)
            .field("ended", &self.ended)
            .field("muted", &self.muted)
            .field("volume", &self.volume)
            .field("loop_enabled", &self.loop_enabled)
            .field("ab_loop", &self.ab_loop)
            .field("has_frame", &self.current_frame.is_some())
            .finish_non_exhaustive()
    }
}

fn cf_string_as_ns_string(cf: &'static CFString) -> &'static NSString {
    // SAFETY: `CFString` and `NSString` are toll-free bridged on Apple platforms, and `cf` is
    // a `'static` CoreVideo constant symbol valid for the lifetime of the process.
    unsafe { &*ptr::from_ref(cf).cast::<NSString>() }
}

fn extract_codec_from_track(track: &AnyObject) -> Option<String> {
    // SAFETY: `track` is a valid `AVAssetTrack`; `formatDescriptions` returns an `NSArray`.
    unsafe {
        let descs: Option<Retained<AnyObject>> = msg_send![track, formatDescriptions];
        let descs = descs?;
        let count: usize = msg_send![&*descs, count];
        if count == 0 {
            return None;
        }
        let first: Option<Retained<AnyObject>> = msg_send![&*descs, objectAtIndex: 0usize];
        let first = first?;
        let sub_type = CMFormatDescriptionGetMediaSubType(Retained::as_ptr(&first));
        Some(format_fourcc(sub_type))
    }
}

impl MacVideoPlayer {
    /// Synchronously inspects a local file header via `AVURLAsset` to determine whether
    /// `AVFoundation` can play it and it contains at least one video or audio track.
    #[must_use]
    pub(crate) fn is_playable_media(path: &Path) -> bool {
        objc2::rc::autoreleasepool(|_| {
            let Some(path_str) = path.to_str() else {
                return false;
            };
            let Some(asset_cls) = AnyClass::get(c"AVURLAsset") else {
                return false;
            };
            let ns_path = NSString::from_str(path_str);
            let url = NSURL::fileURLWithPath(&ns_path);
            let nil_opts: *const AnyObject = ptr::null();
            // SAFETY: `url` is a valid `NSURL` and `nil_opts` passes nil options to `AVURLAsset`.
            let asset: Option<Retained<AnyObject>> =
                unsafe { msg_send![asset_cls, URLAssetWithURL: &*url, options: nil_opts] };
            let Some(asset) = asset else {
                return false;
            };
            // SAFETY: `asset` is a valid retained `AVURLAsset`.
            let playable: Bool = unsafe { msg_send![&*asset, isPlayable] };
            if !playable.as_bool() {
                return false;
            }
            let has_video = Self::track_count(&asset, "vide") > 0;
            let has_audio = Self::track_count(&asset, "soun") > 0;
            has_video || has_audio
        })
    }

    fn track_count(asset: &AnyObject, media_type: &str) -> usize {
        let mt = NSString::from_str(media_type);
        // SAFETY: `asset` is a valid `AVAsset`.
        unsafe {
            let tracks: Option<Retained<AnyObject>> = msg_send![asset, tracksWithMediaType: &*mt];
            tracks.map_or(0, |t| msg_send![&*t, count])
        }
    }

    /// Opens a local video or audio file with `AVPlayer` and attaches a zero-copy `420f` output.
    pub(crate) fn open(path: &Path) -> Option<Self> {
        Self::open_internal(path, true, true)
    }

    /// Opens a local video file for inline playback (normal 1× rate, optional autoplay).
    pub(crate) fn open_inline(path: &Path, autoplay: bool) -> Option<Self> {
        Self::open_internal(path, autoplay, false)
    }

    fn open_internal(path: &Path, autoplay: bool, use_saved_rate_and_loop: bool) -> Option<Self> {
        let path_str = path.to_str()?;
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);

        let item_cls = AnyClass::get(c"AVPlayerItem")?;
        let player_cls = AnyClass::get(c"AVPlayer")?;
        let output_cls = AnyClass::get(c"AVPlayerItemVideoOutput")?;

        // SAFETY: `url` is a valid `NSURL`.
        let item: Option<Retained<AnyObject>> =
            unsafe { msg_send![item_cls, playerItemWithURL: &*url] };
        let item = item?;

        let fmt_key = cf_string_as_ns_string(unsafe { kCVPixelBufferPixelFormatTypeKey });
        let metal_key = cf_string_as_ns_string(unsafe { kCVPixelBufferMetalCompatibilityKey });
        let io_key = cf_string_as_ns_string(unsafe { kCVPixelBufferIOSurfacePropertiesKey });

        let fmt_val =
            NSNumber::numberWithUnsignedInt(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        let metal_val = NSNumber::numberWithBool(true);
        let io_val: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();

        let keys: [&NSString; 3] = [fmt_key, metal_key, io_key];
        let vals: [&AnyObject; 3] = [fmt_val.as_ref(), metal_val.as_ref(), io_val.as_ref()];
        let attrs = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &vals);

        // SAFETY: Standard Objective-C `alloc`/`initWithPixelBufferAttributes:` ownership transfer.
        let video_output: Option<Retained<AnyObject>> = unsafe {
            let alloc: objc2::rc::Allocated<AnyObject> = msg_send![output_cls, alloc];
            msg_send![alloc, initWithPixelBufferAttributes: &*attrs]
        };
        let video_output = video_output?;

        // SAFETY: Both `item` and `video_output` are valid retained AVFoundation objects.
        unsafe {
            let _: () = msg_send![&*item, addOutput: &*video_output];
        }

        // SAFETY: `item` is a valid retained `AVPlayerItem`.
        let player: Option<Retained<AnyObject>> =
            unsafe { msg_send![player_cls, playerWithPlayerItem: &*item] };
        let player = player?;

        let prefs = read_prefs();
        let initial_volume = prefs.volume.clamp(0.0, 1.0);
        let initial_rate = if use_saved_rate_and_loop
            && prefs.playback_rate.is_finite()
            && prefs.playback_rate > 0.0
        {
            prefs.playback_rate
        } else {
            1.0
        };
        let loop_enabled = use_saved_rate_and_loop && prefs.loop_enabled;

        // SAFETY: Apply saved preferences and optionally start playback.
        unsafe {
            let _: () = msg_send![&*player, setActionAtItemEnd: AV_PLAYER_ACTION_AT_ITEM_END_PAUSE];
            let _: () = msg_send![&*player, setVolume: initial_volume];
            let _: () = msg_send![&*player, setMuted: Bool::new(prefs.muted)];
            if autoplay {
                let _: () = msg_send![&*player, setRate: initial_rate];
            } else {
                let _: () = msg_send![&*player, pause];
            }
        }

        let file_size_bytes = std::fs::metadata(path).ok().map(|m| m.len());
        let metadata = VideoMetadata {
            file_size_bytes,
            ..Default::default()
        };

        Some(Self {
            player,
            item,
            video_output,
            current_frame: None,
            raw_frame: None,
            rotated_pool: [None, None, None],
            rotated_pool_idx: 0,
            metadata,
            width: 0,
            height: 0,
            duration_secs: 0.0,
            current_secs: 0.0,
            playback_rate: initial_rate,
            playing_intent: autoplay,
            ended: false,
            muted: prefs.muted,
            volume: initial_volume,
            last_nonzero_volume: if initial_volume > 0.05 {
                initial_volume
            } else {
                1.0
            },
            loop_enabled,
            ab_loop: None,
            verified_tracks: false,
            failed: false,
            pending_seek: None,
        })
    }

    #[must_use]
    pub(crate) fn current_frame(&self) -> Option<CFRetained<CVPixelBuffer>> {
        self.current_frame.clone()
    }

    #[must_use]
    pub(crate) fn metadata(&self) -> &VideoMetadata {
        &self.metadata
    }

    #[must_use]
    pub(crate) fn is_playing(&self) -> bool {
        self.playing_intent
    }

    #[must_use]
    pub(crate) fn is_muted(&self) -> bool {
        self.muted || self.volume <= f32::EPSILON
    }

    #[must_use]
    pub(crate) fn effective_volume(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    #[must_use]
    pub(crate) fn is_loop_enabled(&self) -> bool {
        self.loop_enabled
    }

    #[must_use]
    pub(crate) fn playback_rate(&self) -> f32 {
        self.playback_rate
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn ab_loop(&self) -> Option<(f64, f64)> {
        self.ab_loop
    }

    pub(crate) fn set_ab_loop(&mut self, range: Option<(f64, f64)>) {
        self.ab_loop = range.filter(|(a, b)| a.is_finite() && b.is_finite() && *b > *a + 0.05);
    }

    pub(crate) fn play(&mut self) {
        if self.ended && self.duration_secs > 0.0 {
            let start = self.ab_loop.map_or(0.0, |(a, _)| a);
            self.seek_to_seconds(start, true);
        }
        self.ended = false;
        self.playing_intent = true;
        // SAFETY: `self.player` is a valid retained `AVPlayer`.
        unsafe {
            let _: () = msg_send![&*self.player, setRate: self.playback_rate];
        }
    }

    pub(crate) fn pause(&mut self) {
        self.playing_intent = false;
        // SAFETY: `self.player` is a valid retained `AVPlayer`.
        unsafe {
            let _: () = msg_send![&*self.player, pause];
        }
    }

    pub(crate) fn toggle_play_pause(&mut self) {
        if self.playing_intent {
            self.pause();
        } else {
            self.play();
        }
    }

    pub(crate) fn set_playback_rate(&mut self, rate: f32) {
        if !rate.is_finite() || rate <= 0.0 {
            return;
        }
        self.playback_rate = rate;
        update_prefs(|p| p.playback_rate = rate);
        if self.playing_intent {
            // SAFETY: `self.player` is a valid retained `AVPlayer`.
            unsafe {
                let _: () = msg_send![&*self.player, setRate: rate];
            }
        }
    }

    pub(crate) fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        update_prefs(|p| p.muted = muted);
        // SAFETY: `self.player` is a valid retained `AVPlayer`.
        unsafe {
            let _: () = msg_send![&*self.player, setMuted: Bool::new(muted)];
        }
    }

    pub(crate) fn set_volume(&mut self, volume: f32) {
        let clamped = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.volume = clamped;
        update_prefs(|p| p.volume = clamped);
        if clamped > 0.01 {
            self.last_nonzero_volume = clamped;
            if self.muted {
                self.set_muted(false);
            }
        }
        // SAFETY: `self.player` is a valid retained `AVPlayer`.
        unsafe {
            let _: () = msg_send![&*self.player, setVolume: clamped];
        }
    }

    pub(crate) fn step_volume(&mut self, delta: f32) {
        let base = if self.muted { 0.0 } else { self.volume };
        let next = (base + delta).clamp(0.0, 1.0);
        if next <= 0.01 {
            self.set_volume(0.0);
            self.set_muted(true);
        } else {
            self.set_volume(next);
        }
    }

    pub(crate) fn toggle_muted(&mut self) {
        if self.is_muted() {
            if self.volume <= 0.01 {
                let restore = self.last_nonzero_volume.clamp(0.1, 1.0);
                self.set_volume(restore);
            }
            self.set_muted(false);
        } else {
            self.set_muted(true);
        }
    }

    pub(crate) fn toggle_loop(&mut self) {
        self.loop_enabled = !self.loop_enabled;
        let enabled = self.loop_enabled;
        update_prefs(|p| p.loop_enabled = enabled);
    }

    pub(crate) fn seek_to_seconds(&mut self, seconds: f64, exact: bool) {
        let clamped = if self.duration_secs > 0.0 && seconds.is_finite() {
            seconds.clamp(0.0, self.duration_secs)
        } else if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        let target = CMTime::from_seconds(clamped);
        let tolerance = if exact {
            CMTime::ZERO
        } else {
            CMTime::from_seconds(0.05)
        };
        self.current_secs = clamped;
        self.pending_seek = Some((clamped, Instant::now()));
        if self.duration_secs > 0.0 && clamped < (self.duration_secs - 0.05).max(0.0) {
            self.ended = false;
        }
        // SAFETY: `self.player` is a valid retained `AVPlayer`; `CMTime` matches Apple's ABI.
        unsafe {
            let _: () = msg_send![
                &*self.player,
                seekToTime: target,
                toleranceBefore: tolerance,
                toleranceAfter: tolerance
            ];
        }
    }

    pub(crate) fn step_by_frames(&mut self, count: isize) {
        self.pending_seek = None;
        self.pause();
        // SAFETY: `self.item` is a valid retained `AVPlayerItem`.
        unsafe {
            let can_step: Bool = if count >= 0 {
                msg_send![&*self.item, canStepForward]
            } else {
                msg_send![&*self.item, canStepBackward]
            };
            if can_step.as_bool() {
                let _: () = msg_send![&*self.item, stepByCount: count];
            }
        }
    }

    /// Captures the currently displayed video frame as upright `RGBA8` bytes `(width, height, rgba)`.
    #[must_use]
    pub(crate) fn capture_current_frame_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        let buf = self.raw_frame.as_ref().or(self.current_frame.as_ref())?;
        if CVPixelBufferGetPixelFormatType(buf) != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange {
            return None;
        }
        let rotation = if self.raw_frame.is_some() {
            self.metadata.rotation_degrees
        } else {
            0
        };
        let src_w = CVPixelBufferGetWidth(buf);
        let src_h = CVPixelBufferGetHeight(buf);

        // SAFETY: Read-only lock guarantees base addresses stay valid until unlocked.
        if unsafe { CVPixelBufferLockBaseAddress(buf, CVPixelBufferLockFlags::ReadOnly) }
            != kCVReturnSuccess
        {
            return None;
        }

        let result = (|| {
            let y_ptr = CVPixelBufferGetBaseAddressOfPlane(buf, 0).cast::<u8>();
            let uv_ptr = CVPixelBufferGetBaseAddressOfPlane(buf, 1).cast::<u8>();
            if y_ptr.is_null() || uv_ptr.is_null() {
                return None;
            }
            let y_stride = CVPixelBufferGetBytesPerRowOfPlane(buf, 0);
            let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(buf, 1);
            let y_len = y_stride.checked_mul(src_h)?;
            let uv_len = uv_stride.checked_mul(CVPixelBufferGetHeightOfPlane(buf, 1))?;
            // SAFETY: Buffer is locked read-only and plane lengths match CoreVideo dimensions.
            let y_slice = unsafe { std::slice::from_raw_parts(y_ptr, y_len) };
            let uv_slice = unsafe { std::slice::from_raw_parts(uv_ptr, uv_len) };
            nv12_full_range_to_rgba(
                y_slice, y_stride, uv_slice, uv_stride, src_w, src_h, rotation,
            )
        })();

        // SAFETY: Matches the successful lock above.
        unsafe {
            let _ = CVPixelBufferUnlockBaseAddress(buf, CVPixelBufferLockFlags::ReadOnly);
        }
        result
    }

    fn inspect_tracks(&mut self) {
        let mut meta = VideoMetadata {
            file_size_bytes: self.metadata.file_size_bytes,
            ..Default::default()
        };
        // SAFETY: `self.item` is a valid `AVPlayerItem`.
        unsafe {
            let asset: Option<Retained<AnyObject>> = msg_send![&*self.item, asset];
            let Some(asset) = asset else {
                self.metadata = meta;
                return;
            };
            let vid_mt = NSString::from_str("vide");
            let vid_tracks: Option<Retained<AnyObject>> =
                msg_send![&*asset, tracksWithMediaType: &*vid_mt];
            if let Some(tracks) = vid_tracks {
                let count: usize = msg_send![&*tracks, count];
                if count > 0 {
                    meta.has_video = true;
                    let first: Option<Retained<AnyObject>> =
                        msg_send![&*tracks, objectAtIndex: 0usize];
                    if let Some(track) = first {
                        let fps: f32 = msg_send![&*track, nominalFrameRate];
                        if fps.is_finite() && fps > 0.0 {
                            meta.fps = Some(fps);
                        }
                        let bps: f32 = msg_send![&*track, estimatedDataRate];
                        if bps.is_finite() && bps > 0.0 {
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            let bps_u64 = bps.round() as u64;
                            meta.bitrate_bps = Some(bps_u64);
                        }
                        let transform: CGAffineTransform = msg_send![&*track, preferredTransform];
                        meta.rotation_degrees = rotation_degrees_from_transform(
                            transform.a,
                            transform.b,
                            transform.c,
                            transform.d,
                        );
                        meta.codec = extract_codec_from_track(&track);
                    }
                }
            }
            let aud_mt = NSString::from_str("soun");
            let aud_tracks: Option<Retained<AnyObject>> =
                msg_send![&*asset, tracksWithMediaType: &*aud_mt];
            if let Some(tracks) = aud_tracks {
                let count: usize = msg_send![&*tracks, count];
                if count > 0 {
                    meta.has_audio = true;
                    if !meta.has_video {
                        let first: Option<Retained<AnyObject>> =
                            msg_send![&*tracks, objectAtIndex: 0usize];
                        if let Some(track) = first {
                            let bps: f32 = msg_send![&*track, estimatedDataRate];
                            if bps.is_finite() && bps > 0.0 {
                                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                                let bps_u64 = bps.round() as u64;
                                meta.bitrate_bps = Some(bps_u64);
                            }
                            meta.codec = extract_codec_from_track(&track);
                        }
                    }
                }
            }
        }
        self.metadata = meta;
    }

    fn try_copy_frame_at(&mut self, time: CMTime) -> bool {
        if !time.is_numeric() || !self.metadata.has_video {
            return false;
        }
        // SAFETY: `self.video_output` is a valid retained `AVPlayerItemVideoOutput`.
        let has_new: Bool =
            unsafe { msg_send![&*self.video_output, hasNewPixelBufferForItemTime: time] };
        if !has_new.as_bool() {
            return false;
        }
        // SAFETY: `copyPixelBufferForItemTime:itemTimeForDisplay:` returns a retained buffer.
        let raw_ptr: *mut CVPixelBuffer = unsafe {
            msg_send![
                &*self.video_output,
                copyPixelBufferForItemTime: time,
                itemTimeForDisplay: ptr::null_mut::<CMTime>()
            ]
        };
        let Some(nn) = NonNull::new(raw_ptr) else {
            return false;
        };
        // SAFETY: `nn` is a non-null `CF_RETURNS_RETAINED` `CVPixelBufferRef`.
        let buf = unsafe { CFRetained::from_raw(nn) };
        if CVPixelBufferGetPixelFormatType(&buf) != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange {
            return false;
        }
        let rotation = self.metadata.rotation_degrees;
        let display_buf = if matches!(rotation, 90 | 180 | 270) {
            let slot_idx = self.rotated_pool_idx;
            let rotated =
                rotate_nv12_pixel_buffer(&buf, rotation, &mut self.rotated_pool[slot_idx]);
            if rotated.is_some() {
                self.rotated_pool_idx = (self.rotated_pool_idx + 1) % self.rotated_pool.len();
            }
            rotated.unwrap_or_else(|| buf.clone())
        } else {
            buf.clone()
        };
        let w = u32::try_from(CVPixelBufferGetWidth(&display_buf)).unwrap_or(u32::MAX);
        let h = u32::try_from(CVPixelBufferGetHeight(&display_buf)).unwrap_or(u32::MAX);
        if w > 0 && h > 0 {
            self.width = w;
            self.height = h;
        }
        self.raw_frame = Some(buf);
        self.current_frame = Some(display_buf);
        true
    }

    /// Polls `AVPlayer` status, time, and pulls the latest decoded `CVPixelBuffer` if available.
    pub(crate) fn poll(&mut self) -> VideoPlaybackSnapshot {
        // SAFETY: `self.item` is a valid retained `AVPlayerItem`.
        let raw_status: isize = unsafe { msg_send![&*self.item, status] };
        let status = match raw_status {
            AV_PLAYER_ITEM_STATUS_READY_TO_PLAY => VideoPlayerStatus::Ready,
            AV_PLAYER_ITEM_STATUS_FAILED => VideoPlayerStatus::Failed,
            _ => VideoPlayerStatus::Loading,
        };

        if self.failed || status == VideoPlayerStatus::Failed {
            self.failed = true;
            self.playing_intent = false;
            return VideoPlaybackSnapshot {
                status: VideoPlayerStatus::Failed,
                current_secs: self.current_secs,
                duration_secs: self.duration_secs,
                is_playing: false,
                width: self.width,
                height: self.height,
                frame_updated: false,
            };
        }

        let mut frame_updated = false;
        if status == VideoPlayerStatus::Ready {
            if !self.verified_tracks {
                self.verified_tracks = true;
                self.inspect_tracks();
                if !self.metadata.has_video && !self.metadata.has_audio {
                    self.failed = true;
                    self.pause();
                    return VideoPlaybackSnapshot {
                        status: VideoPlayerStatus::Failed,
                        current_secs: 0.0,
                        duration_secs: 0.0,
                        is_playing: false,
                        width: 0,
                        height: 0,
                        frame_updated: false,
                    };
                }
            }

            // SAFETY: `self.item` and `self.player` are valid retained AVFoundation objects.
            let (duration_cm, current_cm, rate, pres_size): (CMTime, CMTime, f32, CGSize) = unsafe {
                (
                    msg_send![&*self.item, duration],
                    msg_send![&*self.player, currentTime],
                    msg_send![&*self.player, rate],
                    msg_send![&*self.item, presentationSize],
                )
            };

            if let Some(dur) = duration_cm.to_seconds() {
                self.duration_secs = dur;
            }
            if let Some(cur) = current_cm.to_seconds() {
                let clamped_cur = if self.duration_secs > 0.0 {
                    cur.min(self.duration_secs)
                } else {
                    cur
                };
                if let Some((target, started_at)) = self.pending_seek {
                    if (clamped_cur - target).abs() <= 0.15
                        || started_at.elapsed() >= Duration::from_millis(250)
                    {
                        self.pending_seek = None;
                        self.current_secs = clamped_cur;
                    } else {
                        self.current_secs = target;
                    }
                } else {
                    self.current_secs = clamped_cur;
                }
            }
            if self.metadata.has_video
                && self.width == 0
                && self.height == 0
                && pres_size.width.is_finite()
                && pres_size.height.is_finite()
                && pres_size.width > 0.0
                && pres_size.height > 0.0
            {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    self.width = pres_size.width.round().min(f64::from(u32::MAX)) as u32;
                    self.height = pres_size.height.round().min(f64::from(u32::MAX)) as u32;
                }
            }

            if self.metadata.has_video {
                if rate.abs() > f32::EPSILON {
                    // SAFETY: `CACurrentMediaTime` is a thread-safe QuartzCore clock query.
                    let host_time = unsafe { CACurrentMediaTime() };
                    // SAFETY: `self.video_output` is a valid retained `AVPlayerItemVideoOutput`.
                    let output_time: CMTime =
                        unsafe { msg_send![&*self.video_output, itemTimeForHostTime: host_time] };
                    frame_updated = self.try_copy_frame_at(output_time);
                }
                if !frame_updated {
                    frame_updated = self.try_copy_frame_at(current_cm);
                }
            }

            // Enforce A-B loop range during active playback.
            if self.playing_intent
                && self.pending_seek.is_none()
                && let Some((a, b)) = self.ab_loop
                && self.current_secs >= b
            {
                self.seek_to_seconds(a, true);
                if rate.abs() <= f32::EPSILON {
                    self.play();
                }
            } else if self.playing_intent
                && rate.abs() <= f32::EPSILON
                && self.duration_secs > 0.0
                && self.current_secs >= (self.duration_secs - 0.05).max(0.0)
            {
                if self.loop_enabled {
                    let start = self.ab_loop.map_or(0.0, |(a, _)| a);
                    self.seek_to_seconds(start, true);
                    self.play();
                } else {
                    self.playing_intent = false;
                    self.ended = true;
                }
            }
        }

        VideoPlaybackSnapshot {
            status,
            current_secs: self.current_secs,
            duration_secs: self.duration_secs,
            is_playing: self.playing_intent,
            width: self.width,
            height: self.height,
            frame_updated,
        }
    }
}

impl Drop for MacVideoPlayer {
    fn drop(&mut self) {
        // SAFETY: Stop playback and detach output before releasing Objective-C references.
        unsafe {
            let _: () = msg_send![&*self.player, pause];
            let _: () = msg_send![&*self.item, removeOutput: &*self.video_output];
            let nil: *const AnyObject = ptr::null();
            let _: () = msg_send![&*self.player, replaceCurrentItemWithPlayerItem: nil];
        }
        self.raw_frame = None;
        self.current_frame = None;
        self.rotated_pool = [None, None, None];
    }
}

struct OwnedCgImage(*const CGImage);

impl Drop for OwnedCgImage {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was created via CoreFoundation copy rule (`copyCGImageAtTime:`).
            unsafe { CGImageRelease(self.0) };
        }
    }
}

struct OwnedCgColorSpace(*mut c_void);

impl Drop for OwnedCgColorSpace {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was created via `CGColorSpaceCreateDeviceRGB`.
            unsafe { CGColorSpaceRelease(self.0) };
        }
    }
}

struct OwnedCgContext(*mut c_void);

impl Drop for OwnedCgContext {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was created via `CGBitmapContextCreate`.
            unsafe { CGContextRelease(self.0) };
        }
    }
}

/// Synchronously probes a local video file on a background thread via `AVURLAsset` +
/// `AVAssetImageGenerator`, returning upright dimensions, duration, and premultiplied `BGRA8`
/// pixels for the first frame.
pub(crate) fn extract_video_poster(path: &Path) -> Option<InlineVideoProbeResult> {
    objc2::rc::autoreleasepool(|_| extract_video_poster_inner(path))
}

fn extract_video_poster_inner(path: &Path) -> Option<InlineVideoProbeResult> {
    if !path.is_file() {
        return None;
    }
    let path_str = path.to_str()?;
    let asset_cls = AnyClass::get(c"AVURLAsset")?;
    let gen_cls = AnyClass::get(c"AVAssetImageGenerator")?;

    let ns_path = NSString::from_str(path_str);
    let url = NSURL::fileURLWithPath(&ns_path);
    let nil_opts: *const AnyObject = ptr::null();
    // SAFETY: `url` is a valid `NSURL`; `nil_opts` passes nil options dictionary.
    let asset: Option<Retained<AnyObject>> =
        unsafe { msg_send![asset_cls, URLAssetWithURL: &*url, options: nil_opts] };
    let asset = asset?;

    // SAFETY: `asset` is a valid retained `AVURLAsset`.
    let playable: Bool = unsafe { msg_send![&*asset, isPlayable] };
    if !playable.as_bool() {
        return None;
    }

    let vid_mt = NSString::from_str("vide");
    // SAFETY: `asset` is a valid retained `AVURLAsset`.
    let vid_tracks: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*asset, tracksWithMediaType: &*vid_mt] };
    let vid_tracks = vid_tracks?;
    // SAFETY: `vid_tracks` is a valid `NSArray<AVAssetTrack>`.
    let track_count: usize = unsafe { msg_send![&*vid_tracks, count] };
    if track_count == 0 {
        return None;
    }

    // SAFETY: `track_count > 0`, so index 0 is valid.
    let first_track: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*vid_tracks, objectAtIndex: 0usize] };
    let (mut natural_width, mut natural_height) = (0u32, 0u32);
    if let Some(track) = first_track {
        // SAFETY: `track` is a valid `AVAssetTrack`.
        let (nat_size, transform): (CGSize, CGAffineTransform) = unsafe {
            (
                msg_send![&*track, naturalSize],
                msg_send![&*track, preferredTransform],
            )
        };
        if nat_size.width.is_finite()
            && nat_size.height.is_finite()
            && nat_size.width > 0.0
            && nat_size.height > 0.0
        {
            let rot =
                rotation_degrees_from_transform(transform.a, transform.b, transform.c, transform.d);
            let (w_f, h_f) = match rot {
                90 | 270 => (nat_size.height, nat_size.width),
                _ => (nat_size.width, nat_size.height),
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                natural_width = w_f.round().min(f64::from(u32::MAX)) as u32;
                natural_height = h_f.round().min(f64::from(u32::MAX)) as u32;
            }
        }
    }

    // SAFETY: `asset` is a valid `AVURLAsset`.
    let duration_cm: CMTime = unsafe { msg_send![&*asset, duration] };
    let duration_secs = duration_cm.to_seconds().unwrap_or(0.0);

    // SAFETY: `asset` is a valid `AVAsset`.
    let generator: Option<Retained<AnyObject>> =
        unsafe { msg_send![gen_cls, assetImageGeneratorWithAsset: &*asset] };
    let generator = generator?;

    let max_size = CGSize {
        width: INLINE_VIDEO_POSTER_MAX_W,
        height: INLINE_VIDEO_POSTER_MAX_H,
    };
    // SAFETY: Configure upright thumbnail generation capped to 2× Retina inline box.
    unsafe {
        let _: () = msg_send![&*generator, setAppliesPreferredTrackTransform: Bool::YES];
        let _: () = msg_send![&*generator, setMaximumSize: max_size];
        let _: () = msg_send![&*generator, setRequestedTimeToleranceBefore: CMTime::ZERO];
        let _: () = msg_send![
            &*generator,
            setRequestedTimeToleranceAfter: CMTime::from_seconds(2.0)
        ];
    }

    // SAFETY: `copyCGImageAtTime:actualTime:error:` returns a retained `CGImageRef` or null.
    let mut raw_cg: *const CGImage = unsafe {
        msg_send![
            &*generator,
            copyCGImageAtTime: CMTime::ZERO,
            actualTime: ptr::null_mut::<CMTime>(),
            error: ptr::null_mut::<*mut AnyObject>()
        ]
    };
    if raw_cg.is_null() {
        // Fallback for streams whose first keyframe starts past 2s.
        // SAFETY: Same valid `AVAssetImageGenerator` with unbounded forward tolerance.
        unsafe {
            let _: () =
                msg_send![&*generator, setRequestedTimeToleranceAfter: CMTime::POSITIVE_INFINITY];
            raw_cg = msg_send![
                &*generator,
                copyCGImageAtTime: CMTime::ZERO,
                actualTime: ptr::null_mut::<CMTime>(),
                error: ptr::null_mut::<*mut AnyObject>()
            ];
        }
    }
    if raw_cg.is_null() {
        return None;
    }
    let cg_image = OwnedCgImage(raw_cg);

    // SAFETY: `cg_image.0` is a valid non-null `CGImageRef`.
    let poster_w = unsafe { CGImageGetWidth(cg_image.0) };
    let poster_h = unsafe { CGImageGetHeight(cg_image.0) };
    if poster_w == 0 || poster_h == 0 {
        return None;
    }

    let bytes_per_row = poster_w.checked_mul(4)?;
    let byte_len = bytes_per_row.checked_mul(poster_h)?;
    let mut poster_bgra = vec![0u8; byte_len];

    // SAFETY: Creates a CoreGraphics device RGB color space owned by `OwnedCgColorSpace`.
    let color_space = OwnedCgColorSpace(unsafe { CGColorSpaceCreateDeviceRGB() });
    if color_space.0.is_null() {
        return None;
    }
    // SAFETY: `poster_bgra` stays alive and pinned for the entire lifetime of `bitmap_ctx`.
    let bitmap_ctx = OwnedCgContext(unsafe {
        CGBitmapContextCreate(
            poster_bgra.as_mut_ptr().cast::<c_void>(),
            poster_w,
            poster_h,
            8,
            bytes_per_row,
            color_space.0,
            CG_BITMAP_INFO_BGRA8_PREMULTIPLIED,
        )
    });
    if bitmap_ctx.0.is_null() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let draw_rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(poster_w as f64, poster_h as f64),
    );
    // SAFETY: `bitmap_ctx.0` and `cg_image.0` are valid non-null CoreGraphics objects.
    unsafe {
        CGContextDrawImage(bitmap_ctx.0, draw_rect, cg_image.0);
    }
    drop(bitmap_ctx);

    let poster_width = u32::try_from(poster_w).ok()?;
    let poster_height = u32::try_from(poster_h).ok()?;
    if natural_width == 0 || natural_height == 0 {
        natural_width = poster_width;
        natural_height = poster_height;
    }

    Some(InlineVideoProbeResult {
        natural_width,
        natural_height,
        duration_secs,
        poster_width,
        poster_height,
        poster_bgra,
    })
}

#[derive(Debug)]
struct MacInlineVideoPlayer {
    inner: MacVideoPlayer,
}

impl InlineVideoPlayer for MacInlineVideoPlayer {
    fn poll(&mut self) -> InlineVideoSnapshot {
        let snap = self.inner.poll();
        let status = match snap.status {
            VideoPlayerStatus::Loading => InlineVideoPlayerStatus::Loading,
            VideoPlayerStatus::Ready => InlineVideoPlayerStatus::Ready,
            VideoPlayerStatus::Failed => InlineVideoPlayerStatus::Failed,
        };
        InlineVideoSnapshot {
            status,
            current_secs: snap.current_secs,
            duration_secs: snap.duration_secs,
            is_playing: snap.is_playing,
            frame_updated: snap.frame_updated,
        }
    }

    fn render_frame(&self) -> Option<AnyElement> {
        let buf = self.inner.current_frame()?;
        Some(
            surface(buf)
                .size_full()
                .object_fit(ObjectFit::Fill)
                .into_any_element(),
        )
    }

    fn is_playing(&self) -> bool {
        self.inner.is_playing()
    }

    fn is_muted(&self) -> bool {
        self.inner.is_muted()
    }

    fn play(&mut self) {
        self.inner.play();
    }

    fn pause(&mut self) {
        self.inner.pause();
    }

    fn toggle_muted(&mut self) {
        self.inner.toggle_muted();
    }

    fn seek_to_seconds(&mut self, seconds: f64, exact: bool) {
        self.inner.seek_to_seconds(seconds, exact);
    }
}

/// Native macOS [`InlineVideoBackend`] powered by `AVFoundation` + `CoreVideo` + `CoreGraphics`.
#[derive(Debug, Default)]
pub(crate) struct MacInlineVideoBackend;

impl InlineVideoBackend for MacInlineVideoBackend {
    fn probe(&self, path: &Path) -> Option<InlineVideoProbeResult> {
        extract_video_poster(path)
    }

    fn open_player(&self, path: &Path, autoplay: bool) -> Option<Box<dyn InlineVideoPlayer>> {
        let inner = MacVideoPlayer::open_inline(path, autoplay)?;
        Some(Box::new(MacInlineVideoPlayer { inner }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_degrees_and_fourcc_helpers() {
        assert_eq!(rotation_degrees_from_transform(1.0, 0.0, 0.0, 1.0), 0);
        assert_eq!(rotation_degrees_from_transform(0.0, 1.0, -1.0, 0.0), 90);
        assert_eq!(rotation_degrees_from_transform(-1.0, 0.0, 0.0, -1.0), 180);
        assert_eq!(rotation_degrees_from_transform(0.0, -1.0, 1.0, 0.0), 270);
        assert_eq!(rotation_degrees_from_transform(f64::NAN, 0.0, 0.0, 1.0), 0);

        assert_eq!(format_fourcc(u32::from_be_bytes(*b"avc1")), "H.264");
        assert_eq!(format_fourcc(u32::from_be_bytes(*b"hvc1")), "HEVC (H.265)");
        assert_eq!(format_fourcc(u32::from_be_bytes(*b"mp4a")), "AAC");
    }

    #[test]
    fn nv12_to_rgba_converts_and_rotates() {
        // 2x2 neutral gray frame (Y=128, Cb=128, Cr=128).
        let y = [10u8, 200u8, 50u8, 150u8];
        let uv = [128u8, 128u8];
        let (w, h, rgba) = nv12_full_range_to_rgba(&y, 2, &uv, 2, 2, 2, 0).expect("rgba 0");
        assert_eq!((w, h), (2, 2));
        assert_eq!(rgba[0], 10);
        assert_eq!(rgba[4], 200);
        assert_eq!(rgba[8], 50);
        assert_eq!(rgba[12], 150);

        // Rotate 90 CW: (sx=0, sy=0)=10 moves to (dx=1, dy=0) -> index 1.
        let (rw, rh, rot) = nv12_full_range_to_rgba(&y, 2, &uv, 2, 2, 2, 90).expect("rgba 90");
        assert_eq!((rw, rh), (2, 2));
        assert_eq!(rot[4], 10);
        assert_eq!(rot[0], 50);
        assert_eq!(rot[12], 200);
        assert_eq!(rot[8], 150);
    }

    #[test]
    fn cm_time_round_trips_and_guards_invalid_values() {
        assert_eq!(CMTime::ZERO.to_seconds(), Some(0.0));
        let t = CMTime::from_seconds(12.5);
        assert!((t.to_seconds().expect("numeric") - 12.5).abs() < 1e-3);

        let neg = CMTime::from_seconds(-3.0);
        assert_eq!(neg.to_seconds(), Some(0.0));

        let nan = CMTime::from_seconds(f64::NAN);
        assert_eq!(nan.to_seconds(), Some(0.0));

        let invalid = CMTime {
            value: 100,
            timescale: 600,
            flags: 0,
            epoch: 0,
        };
        assert_eq!(invalid.to_seconds(), None);

        let indefinite = CMTime {
            value: 0,
            timescale: 0,
            flags: CM_TIME_FLAG_VALID | CM_TIME_FLAG_INDEFINITE,
            epoch: 0,
        };
        assert_eq!(indefinite.to_seconds(), None);
    }

    #[test]
    fn mac_video_player_exercises_avfoundation_bindings_and_fails_on_invalid_file() {
        let dir = std::env::temp_dir().join(format!(
            "aera-video-player-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let bad_mp4 = dir.join("corrupt.mp4");
        std::fs::write(&bad_mp4, b"not a valid mp4 container").expect("write bad mp4");

        assert!(
            !MacVideoPlayer::is_playable_media(&bad_mp4),
            "corrupt mp4 must be rejected by AVURLAsset probe"
        );
        assert!(
            extract_video_poster(&bad_mp4).is_none(),
            "corrupt mp4 must be rejected by poster extraction"
        );
        assert!(
            extract_video_poster(&dir.join("missing.mov")).is_none(),
            "missing file must return None"
        );

        let mut player = MacVideoPlayer::open(&bad_mp4).expect("AVPlayer should construct");
        player.set_muted(true);
        assert!(player.is_muted());
        assert!((player.effective_volume() - 0.0).abs() < 1e-6);
        player.toggle_muted();
        assert!(!player.is_muted());
        player.set_volume(0.4);
        assert!((player.effective_volume() - 0.4).abs() < 1e-6);
        player.step_volume(-0.5);
        assert!(player.is_muted());
        player.toggle_muted();
        assert!(!player.is_muted());
        assert!((player.effective_volume() - 0.4).abs() < 1e-6);
        player.set_volume(1.0);
        player.set_playback_rate(0.5);
        assert!((player.playback_rate() - 0.5).abs() < 1e-6);
        player.set_playback_rate(1.0);
        player.toggle_loop();
        assert!(player.is_loop_enabled());
        player.toggle_loop();
        player.set_ab_loop(Some((0.5, 2.0)));
        assert_eq!(player.ab_loop(), Some((0.5, 2.0)));
        player.set_ab_loop(Some((2.0, 2.0)));
        assert_eq!(player.ab_loop(), None);
        player.seek_to_seconds(1.0, true);
        player.step_by_frames(1);
        player.pause();
        assert!(!player.is_playing());
        player.play();
        assert!(player.is_playing());
        let snap = player.poll();
        assert_ne!(snap.status, VideoPlayerStatus::Ready);
        assert!(player.current_frame().is_none());
        assert!(player.capture_current_frame_rgba().is_none());
        drop(player);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_video_poster_decodes_real_mov_in_bgra_order_when_ffmpeg_present() {
        let dir = std::env::temp_dir().join(format!(
            "aera-video-poster-real-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let mov_path = dir.join("red_clip.mov");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=320x180:d=1",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
            ])
            .arg(&mov_path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let probe = extract_video_poster(&mov_path).expect("real .mov should extract poster");
        assert_eq!(probe.natural_width, 320);
        assert_eq!(probe.natural_height, 180);
        assert!(
            probe.duration_secs >= 0.8 && probe.duration_secs <= 1.3,
            "unexpected duration: {}",
            probe.duration_secs
        );
        assert_eq!(
            probe.poster_bgra.len(),
            probe.poster_width as usize * probe.poster_height as usize * 4
        );
        // Sample center pixel: pure red in BGRA8 must have low B, low G, high R, alpha 255.
        let cx = probe.poster_width as usize / 2;
        let cy = probe.poster_height as usize / 2;
        let idx = (cy * probe.poster_width as usize + cx) * 4;
        let [b, g, r, a] = [
            probe.poster_bgra[idx],
            probe.poster_bgra[idx + 1],
            probe.poster_bgra[idx + 2],
            probe.poster_bgra[idx + 3],
        ];
        assert!(
            r > 200 && g < 60 && b < 60 && a == 255,
            "expected red pixel in BGRA8 [B,G,R,A], got [{b}, {g}, {r}, {a}]"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
