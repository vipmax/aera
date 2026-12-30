use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, Context, CursorStyle, FocusHandle, Image, ImageFormat, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point,
    StatefulInteractiveElement, Styled, Window, anchored, canvas, deferred, div, img, prelude::*,
    px, svg,
};
use image::imageops::FilterType;

use crate::chat_view::{AvatarSettingsChanged, ChatView};
use crate::theme::ChatTheme;

/// Minimal theme-tinted vector silhouette whose lower arc matches the r=12 circular avatar clip.
pub(crate) const DEFAULT_USER_AVATAR_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><circle cx="12" cy="9.1" r="3.9"/><path d="M2.713 19.6C4.4 16.3 7.8 14.7 12 14.7s7.6 1.6 9.287 4.9A12 12 0 0 1 2.713 19.6Z"/></svg>"#;

/// Minimal accent-tinted vector sparkle used for the agent avatar when no custom photo is set.
pub(crate) const DEFAULT_AGENT_AVATAR_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M10.6 5.9l1.28 3.62a2.6 2.6 0 0 0 1.6 1.6l3.62 1.28-3.62 1.28a2.6 2.6 0 0 0-1.6 1.6l-1.28 3.62-1.28-3.62a2.6 2.6 0 0 0-1.6-1.6L4.1 12.4l3.62-1.28a2.6 2.6 0 0 0 1.6-1.6Z"/><path d="M17.1 5.3l.48 1.36a.95.95 0 0 0 .58.58l1.36.48-1.36.48a.95.95 0 0 0-.58.58l-.48 1.36-.48-1.36a.95.95 0 0 0-.58-.58l-1.36-.48 1.36-.48a.95.95 0 0 0 .58-.58Z" opacity="0.82"/></svg>"#;

pub(crate) fn render_default_user_avatar(size_px: f32, theme: &ChatTheme) -> AnyElement {
    div()
        .w(px(size_px))
        .h(px(size_px))
        .rounded_full()
        .overflow_hidden()
        .flex_shrink_0()
        .bg(theme.surface.blend(theme.fg.alpha(0.07)))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .data(DEFAULT_USER_AVATAR_SVG)
                .size(px(size_px))
                .text_color(theme.muted.alpha(0.75)),
        )
        .into_any_element()
}

pub(crate) fn render_default_agent_avatar(size_px: f32, theme: &ChatTheme) -> AnyElement {
    div()
        .w(px(size_px))
        .h(px(size_px))
        .rounded_full()
        .overflow_hidden()
        .flex_shrink_0()
        .bg(theme.surface.blend(theme.accent.alpha(0.14)))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .data(DEFAULT_AGENT_AVATAR_SVG)
                .size(px(size_px))
                .text_color(theme.accent),
        )
        .into_any_element()
}

pub(crate) fn render_agent_avatar(
    avatar: Option<Arc<Image>>,
    size_px: f32,
    theme: &ChatTheme,
) -> AnyElement {
    match avatar {
        Some(img_src) => img(img_src)
            .w(px(size_px))
            .h(px(size_px))
            .rounded_full()
            .into_any_element(),
        None => render_default_agent_avatar(size_px, theme),
    }
}

pub const DEFAULT_AVATAR_SIZE: f32 = 46.0;
pub const MIN_AVATAR_SIZE: f32 = 24.0;
pub const MAX_AVATAR_SIZE: f32 = 64.0;

/// Sentinel `agent_id` applying one custom avatar across all agents and profiles.
pub const ALL_AGENTS_AVATAR_ID: &str = "*";
pub const ALL_AGENTS_AVATAR_LABEL: &str = "All Agents";

const AVATAR_POPOVER_BODY_HEIGHT: f32 = 286.0;
const CROP_BOX_PX: f32 = 180.0;
const CROP_CIRCLE_PX: f32 = 160.0;
const OUTPUT_AVATAR_PX: u32 = 256;
const MIN_ZOOM: f32 = 1.0;
const MAX_ZOOM: f32 = 3.0;

fn sanitize_avatar_size(size: f32, fallback: f32) -> f32 {
    let base = if size.is_finite() {
        size
    } else if fallback.is_finite() {
        fallback
    } else {
        DEFAULT_AVATAR_SIZE
    };
    base.clamp(MIN_AVATAR_SIZE, MAX_AVATAR_SIZE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarPopoverTab {
    UserAvatar,
    AgentAvatar,
    ChatSizes,
}

#[derive(Clone, Debug)]
pub struct AvatarEditDraft {
    pub bytes: Vec<u8>,
    pub img_w: u32,
    pub img_h: u32,
    pub preview_image: Option<Arc<Image>>,
    pub zoom: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub flipped: bool,
    pub dirty: bool,
    pub reset_to_default: bool,
}

impl AvatarEditDraft {
    pub fn empty_default() -> Self {
        Self {
            bytes: Vec::new(),
            img_w: 1,
            img_h: 1,
            preview_image: None,
            zoom: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            flipped: false,
            dirty: false,
            reset_to_default: false,
        }
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        if bytes.is_empty() {
            return Self::empty_default();
        }
        let (img_w, img_h, preview_image) = decode_dimensions_and_gpui_image(&bytes);
        Self {
            bytes,
            img_w,
            img_h,
            preview_image: Some(preview_image),
            zoom: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            flipped: false,
            dirty: false,
            reset_to_default: false,
        }
    }

    pub fn clamp_offsets(&mut self) {
        self.zoom = if self.zoom.is_finite() {
            self.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            MIN_ZOOM
        };
        let (scaled_w, scaled_h) = self.scaled_preview_size();
        let max_x = ((scaled_w - CROP_CIRCLE_PX) * 0.5).max(0.0);
        let max_y = ((scaled_h - CROP_CIRCLE_PX) * 0.5).max(0.0);
        self.offset_x = if self.offset_x.is_finite() {
            self.offset_x.clamp(-max_x, max_x)
        } else {
            0.0
        };
        self.offset_y = if self.offset_y.is_finite() {
            self.offset_y.clamp(-max_y, max_y)
        } else {
            0.0
        };
    }

    pub fn scaled_preview_size(&self) -> (f32, f32) {
        let w = self.img_w.max(1) as f32;
        let h = self.img_h.max(1) as f32;
        let base_scale = (CROP_CIRCLE_PX / w).max(CROP_CIRCLE_PX / h);
        let zoom = if self.zoom.is_finite() {
            self.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            MIN_ZOOM
        };
        let scale = base_scale * zoom;
        (w * scale, h * scale)
    }

    pub fn toggle_flip(&mut self) {
        if self.preview_image.is_none() {
            return;
        }
        if let Ok(decoded) = image::load_from_memory(&self.bytes) {
            let flipped_img = decoded.fliph();
            let mut out = Vec::new();
            if flipped_img
                .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
                .is_ok()
            {
                self.preview_image =
                    Some(Arc::new(Image::from_bytes(ImageFormat::PNG, out.clone())));
                self.bytes = out;
                self.flipped = !self.flipped;
                self.offset_x = -self.offset_x;
                self.dirty = true;
                self.reset_to_default = false;
            }
        }
    }
}

#[derive(Debug)]
pub struct AvatarPopoverState {
    pub anchor: Point<Pixels>,
    pub active_tab: AvatarPopoverTab,
    pub user_draft: AvatarEditDraft,
    pub selected_agent_id: String,
    pub agent_draft: AvatarEditDraft,
    pub avatar_size: f32,
    pub show_profile_menu: bool,
    pub dragging_crop_last: Option<Point<Pixels>>,
    pub dragging_zoom: bool,
    pub dragging_size: bool,
    pub zoom_track_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    pub size_track_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    pub focus_handle: FocusHandle,
    pub previous_focus: Option<FocusHandle>,
}

pub fn default_avatars_dir() -> Option<PathBuf> {
    let home = aera_ui::home_dir()?;
    Some(home.join("aera").join("avatars"))
}

pub fn avatar_file_name(key: &str) -> String {
    let sanitized: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{sanitized}.png")
}

pub(crate) fn agent_avatar_file_name(agent_id: &str) -> String {
    if agent_id == ALL_AGENTS_AVATAR_ID {
        "agent_all.png".to_string()
    } else {
        avatar_file_name(&format!("agent_{agent_id}"))
    }
}

pub(crate) fn resolve_agent_avatar_path<'a>(
    saved_paths: &'a BTreeMap<String, PathBuf>,
    agent_id: &str,
) -> Option<&'a PathBuf> {
    if agent_id == ALL_AGENTS_AVATAR_ID {
        saved_paths.get(ALL_AGENTS_AVATAR_ID)
    } else {
        saved_paths
            .get(agent_id)
            .or_else(|| saved_paths.get(ALL_AGENTS_AVATAR_ID))
    }
}

pub(crate) fn image_format_for_path(path: &Path) -> ImageFormat {
    match path.extension().and_then(|s| s.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") => {
            ImageFormat::JPEG
        }
        Some(ext) if ext.eq_ignore_ascii_case("webp") => ImageFormat::WEBP,
        _ => ImageFormat::PNG,
    }
}

pub(crate) fn load_avatar_pair(path: &Path) -> Option<(Arc<Image>, Arc<Vec<u8>>)> {
    let bytes = fs::read(path).ok().filter(|b| !b.is_empty())?;
    let img = Arc::new(Image::from_bytes(
        image_format_for_path(path),
        bytes.clone(),
    ));
    Some((img, Arc::new(bytes)))
}

pub(crate) fn load_avatar_draft_from_path(path: &Path) -> AvatarEditDraft {
    fs::read(path)
        .ok()
        .filter(|b| !b.is_empty())
        .map_or_else(AvatarEditDraft::empty_default, AvatarEditDraft::from_bytes)
}

pub fn load_avatar_image_from_path(path: &Path) -> Option<(Vec<u8>, Arc<Image>)> {
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let img = Arc::new(Image::from_bytes(
        image_format_for_path(path),
        bytes.clone(),
    ));
    Some((bytes, img))
}

fn decode_dimensions_and_gpui_image(bytes: &[u8]) -> (u32, u32, Arc<Image>) {
    if let Ok(decoded) = image::load_from_memory(bytes) {
        let w = decoded.width();
        let h = decoded.height();
        let mut png_bytes = Vec::new();
        if decoded
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .is_ok()
        {
            return (
                w,
                h,
                Arc::new(Image::from_bytes(ImageFormat::PNG, png_bytes)),
            );
        }
    }
    (
        256,
        256,
        Arc::new(Image::from_bytes(ImageFormat::PNG, bytes.to_vec())),
    )
}

pub fn render_cropped_png(draft: &AvatarEditDraft) -> Result<Vec<u8>, String> {
    let decoded =
        image::load_from_memory(&draft.bytes).map_err(|e| format!("decode image: {e}"))?;
    let src_w = decoded.width().max(1) as f32;
    let src_h = decoded.height().max(1) as f32;

    let zoom = if draft.zoom.is_finite() {
        draft.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        MIN_ZOOM
    };
    let offset_x = if draft.offset_x.is_finite() {
        draft.offset_x
    } else {
        0.0
    };
    let offset_y = if draft.offset_y.is_finite() {
        draft.offset_y
    } else {
        0.0
    };
    let base_scale = (CROP_CIRCLE_PX / src_w).max(CROP_CIRCLE_PX / src_h);
    let scale = base_scale * zoom;
    let crop_size = (CROP_CIRCLE_PX / scale).min(src_w).min(src_h).max(1.0);
    let center_x = src_w * 0.5 - offset_x / scale;
    let center_y = src_h * 0.5 - offset_y / scale;

    let x = (center_x - crop_size * 0.5)
        .clamp(0.0, (src_w - crop_size).max(0.0))
        .round() as u32;
    let y = (center_y - crop_size * 0.5)
        .clamp(0.0, (src_h - crop_size).max(0.0))
        .round() as u32;
    let side = crop_size.round().max(1.0) as u32;
    let side_w = side.min(decoded.width().saturating_sub(x)).max(1);
    let side_h = side.min(decoded.height().saturating_sub(y)).max(1);

    let cropped = decoded.crop_imm(x, y, side_w, side_h);
    let resized = cropped.resize_exact(OUTPUT_AVATAR_PX, OUTPUT_AVATAR_PX, FilterType::Lanczos3);

    let mut out = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|e| format!("encode png: {e}"))?;
    Ok(out)
}

impl ChatView {
    pub fn open_avatar_popover(
        &mut self,
        tab: AvatarPopoverTab,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.open_avatar_popover_inner(tab, anchor, None, cx);
    }

    pub(crate) fn open_avatar_popover_in_window(
        &mut self,
        tab: AvatarPopoverTab,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_avatar_popover_inner(tab, anchor, Some(window), cx);
    }

    fn open_avatar_popover_inner(
        &mut self,
        tab: AvatarPopoverTab,
        anchor: Point<Pixels>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.overlays.config_menu = None;
        self.overlays.selection_menu = None;
        self.overlays.checkpoint_menu = None;
        self.clear_hover_state();
        let user_draft = self
            .avatars
            .user_avatar_bytes
            .as_ref()
            .map_or_else(AvatarEditDraft::empty_default, |bytes| {
                AvatarEditDraft::from_bytes(bytes.as_ref().clone())
            });
        let agent_draft = self
            .avatars
            .agent_avatar_bytes
            .as_ref()
            .map_or_else(AvatarEditDraft::empty_default, |bytes| {
                AvatarEditDraft::from_bytes(bytes.as_ref().clone())
            });
        let focus_handle = cx.focus_handle();
        let previous_focus = window.as_deref().and_then(|win| win.focused(cx));
        if let Some(win) = window {
            win.focus(&focus_handle, cx);
        }
        let initial_selected_agent_id = if !self
            .avatars
            .saved_agent_paths
            .contains_key(&self.avatars.agent_id)
            && self
                .avatars
                .saved_agent_paths
                .contains_key(ALL_AGENTS_AVATAR_ID)
        {
            ALL_AGENTS_AVATAR_ID.to_string()
        } else {
            self.avatars.agent_id.clone()
        };
        self.avatars.popover = Some(AvatarPopoverState {
            anchor,
            active_tab: tab,
            user_draft,
            selected_agent_id: initial_selected_agent_id,
            agent_draft,
            avatar_size: sanitize_avatar_size(self.avatars.size, DEFAULT_AVATAR_SIZE),
            show_profile_menu: false,
            dragging_crop_last: None,
            dragging_zoom: false,
            dragging_size: false,
            zoom_track_bounds: std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
            size_track_bounds: std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
            focus_handle,
            previous_focus,
        });
        cx.notify();
    }

    pub fn close_avatar_popover(&mut self, cx: &mut Context<Self>) {
        self.close_avatar_popover_with_window(None, cx);
    }

    pub(crate) fn close_avatar_popover_with_window(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(pop) = self.avatars.popover.take() else {
            return;
        };
        if let (Some(win), Some(prev)) = (window, pop.previous_focus)
            && (pop.focus_handle.is_focused(win) || win.focused(cx).is_none())
        {
            win.focus(&prev, cx);
        }
        cx.notify();
    }

    pub(crate) fn handle_avatar_popover_escape(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pop) = &mut self.avatars.popover else {
            return false;
        };
        if pop.show_profile_menu {
            pop.show_profile_menu = false;
            cx.notify();
        } else {
            self.close_avatar_popover_with_window(window, cx);
        }
        true
    }

    pub(crate) fn sync_composer_top_padding(&self, cx: &mut Context<Self>) {
        let safe_size = sanitize_avatar_size(self.avatars.size, DEFAULT_AVATAR_SIZE);
        let text_top = (safe_size * 0.5 - 10.0).max(0.0).round();
        let pad = if text_top < 6.0 { Some(text_top) } else { None };
        self.input_state.update(cx, |input, cx| {
            input.set_top_padding(pad, cx);
        });
    }

    pub fn set_avatar_size(&mut self, size: f32, cx: &mut Context<Self>) {
        if !size.is_finite() {
            return;
        }
        let next = size.clamp(MIN_AVATAR_SIZE, MAX_AVATAR_SIZE);
        if (next - self.avatars.size).abs() > f32::EPSILON {
            self.avatars.size = next;
            self.render_cache.row_cache.clear();
            self.list_state
                .remeasure_items(0..self.list_state.item_count());
        } else {
            self.avatars.size = next;
        }
        self.sync_composer_top_padding(cx);
        self.propagate_avatar_size_to_subagents(next, cx);
        cx.notify();
    }

    pub fn reset_user_avatar(&mut self, cx: &mut Context<Self>) {
        if self.avatars.user_avatar.is_some() || self.avatars.user_avatar_bytes.is_some() {
            self.avatars.user_avatar = None;
            self.avatars.user_avatar_bytes = None;
            self.propagate_avatars_to_subagents(cx);
            cx.notify();
        }
    }

    pub fn reset_agent_avatar(&mut self, cx: &mut Context<Self>) {
        if self.avatars.agent_avatar.is_some() || self.avatars.agent_avatar_bytes.is_some() {
            self.avatars.agent_avatar = None;
            self.avatars.agent_avatar_bytes = None;
            self.propagate_avatars_to_subagents(cx);
            cx.notify();
        }
    }

    pub(crate) fn apply_custom_user_avatar(
        &mut self,
        image: Arc<Image>,
        bytes: Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        self.avatars.user_avatar = Some(image);
        self.avatars.user_avatar_bytes = Some(bytes);
        self.propagate_avatars_to_subagents(cx);
        cx.notify();
    }

    pub(crate) fn apply_custom_agent_avatar(
        &mut self,
        image: Arc<Image>,
        bytes: Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        self.avatars.agent_avatar = Some(image);
        self.avatars.agent_avatar_bytes = Some(bytes);
        self.propagate_avatars_to_subagents(cx);
        cx.notify();
    }

    pub fn apply_custom_avatars(
        &mut self,
        user_bytes: Option<Vec<u8>>,
        agent_bytes: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(bytes) = user_bytes {
            if bytes.is_empty() {
                self.avatars.user_avatar = None;
                self.avatars.user_avatar_bytes = None;
            } else {
                self.avatars.user_avatar =
                    Some(Arc::new(Image::from_bytes(ImageFormat::PNG, bytes.clone())));
                self.avatars.user_avatar_bytes = Some(Arc::new(bytes));
            }
        }
        if let Some(bytes) = agent_bytes {
            if bytes.is_empty() {
                self.avatars.agent_avatar = None;
                self.avatars.agent_avatar_bytes = None;
            } else {
                self.avatars.agent_avatar =
                    Some(Arc::new(Image::from_bytes(ImageFormat::PNG, bytes.clone())));
                self.avatars.agent_avatar_bytes = Some(Arc::new(bytes));
            }
        }
        self.propagate_avatars_to_subagents(cx);
        cx.notify();
    }

    #[allow(clippy::unused_self)]
    fn choose_avatar_image(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose Avatar Image".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let Ok(bytes) = fs::read(&path) else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                if let Some(pop) = &mut view.avatars.popover {
                    let mut draft = AvatarEditDraft::from_bytes(bytes);
                    draft.dirty = true;
                    match pop.active_tab {
                        AvatarPopoverTab::UserAvatar => pop.user_draft = draft,
                        AvatarPopoverTab::AgentAvatar => pop.agent_draft = draft,
                        AvatarPopoverTab::ChatSizes => {}
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save_avatar_popover(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(pop) = self.avatars.popover.take() else {
            return;
        };

        // 1. Save avatar size
        let size_rounded = sanitize_avatar_size(pop.avatar_size.round(), self.avatars.size);
        if (size_rounded - self.avatars.size).abs() > f32::EPSILON {
            self.avatars.size = size_rounded;
            self.render_cache.row_cache.clear();
            self.list_state
                .remeasure_items(0..self.list_state.item_count());
        } else {
            self.avatars.size = size_rounded;
        }
        self.sync_composer_top_padding(cx);
        cx.emit(AvatarSettingsChanged::Size(size_rounded));

        // 2. Save user avatar if modified
        if pop.user_draft.reset_to_default {
            self.avatars.user_avatar = None;
            self.avatars.user_avatar_bytes = None;
            cx.emit(AvatarSettingsChanged::UserPath(String::new()));
        } else if pop.user_draft.dirty
            && pop.user_draft.preview_image.is_some()
            && let Ok(png) = render_cropped_png(&pop.user_draft)
            && let Some(dir) = default_avatars_dir()
        {
            let _ = fs::create_dir_all(&dir);
            let path = dir.join("user.png");
            if fs::write(&path, &png).is_ok() {
                self.avatars.user_avatar =
                    Some(Arc::new(Image::from_bytes(ImageFormat::PNG, png.clone())));
                self.avatars.user_avatar_bytes = Some(Arc::new(png));
                cx.emit(AvatarSettingsChanged::UserPath(
                    path.to_string_lossy().into_owned(),
                ));
            }
        }

        // 3. Save agent avatar if modified
        let target_agent_id = pop.selected_agent_id.clone();
        let is_all_agents = target_agent_id == ALL_AGENTS_AVATAR_ID;
        let affects_this_chat = is_all_agents || target_agent_id == self.avatars.agent_id;
        if pop.agent_draft.reset_to_default {
            if is_all_agents {
                Arc::make_mut(&mut self.avatars.saved_agent_paths).clear();
            } else {
                Arc::make_mut(&mut self.avatars.saved_agent_paths).remove(&target_agent_id);
            }
            if affects_this_chat {
                self.avatars.agent_avatar = None;
                self.avatars.agent_avatar_bytes = None;
            }
            cx.emit(AvatarSettingsChanged::AgentPath {
                agent_id: target_agent_id.clone(),
                path: String::new(),
            });
            // If no store synchronously applied the cached `All Agents` fallback
            // (e.g. standalone ChatView), load it asynchronously off the UI thread.
            if !is_all_agents
                && target_agent_id == self.avatars.agent_id
                && self.avatars.agent_avatar.is_none()
                && let Some(all_path) = self
                    .avatars
                    .saved_agent_paths
                    .get(ALL_AGENTS_AVATAR_ID)
                    .cloned()
            {
                let expected = all_path.clone();
                let expected_agent_id = target_agent_id;
                cx.spawn(async move |this, cx| {
                    let loaded = cx
                        .background_executor()
                        .spawn(async move { load_avatar_pair(&all_path) })
                        .await;
                    if let Some((img, bytes)) = loaded {
                        let _ = this.update(cx, |view, cx| {
                            if view.avatars.agent_id == expected_agent_id
                                && view.avatars.agent_avatar.is_none()
                                && resolve_agent_avatar_path(
                                    &view.avatars.saved_agent_paths,
                                    &expected_agent_id,
                                )
                                .map(PathBuf::as_path)
                                    == Some(expected.as_path())
                            {
                                view.avatars.agent_avatar = Some(img);
                                view.avatars.agent_avatar_bytes = Some(bytes);
                                cx.notify();
                            }
                        });
                    }
                })
                .detach();
            }
        } else if pop.agent_draft.dirty
            && pop.agent_draft.preview_image.is_some()
            && let Ok(png) = render_cropped_png(&pop.agent_draft)
            && let Some(dir) = default_avatars_dir()
        {
            let _ = fs::create_dir_all(&dir);
            let path = dir.join(agent_avatar_file_name(&target_agent_id));
            if fs::write(&path, &png).is_ok() {
                if affects_this_chat {
                    self.avatars.agent_avatar =
                        Some(Arc::new(Image::from_bytes(ImageFormat::PNG, png.clone())));
                    self.avatars.agent_avatar_bytes = Some(Arc::new(png));
                }
                cx.emit(AvatarSettingsChanged::AgentPath {
                    agent_id: target_agent_id,
                    path: path.to_string_lossy().into_owned(),
                });
            }
        }

        if let (Some(win), Some(prev)) = (window, pop.previous_focus)
            && (pop.focus_handle.is_focused(win) || win.focused(cx).is_none())
        {
            win.focus(&prev, cx);
        }

        cx.notify();
    }

    pub(crate) fn render_avatar_popover(
        &self,
        pop: &AvatarPopoverState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let active_tab = pop.active_tab;

        let tab_btn = |id: &'static str, label: &'static str, tab: AvatarPopoverTab| {
            let is_active = active_tab == tab;
            div()
                .id(id)
                .flex_1()
                .py(px(5.))
                .px(px(8.))
                .rounded(px(6.))
                .text_center()
                .text_size(aera_ui::rem_px(11.5))
                .font_weight(if is_active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .bg(if is_active {
                    theme.accent
                } else {
                    gpui::transparent_black()
                })
                .text_color(if is_active {
                    theme.accent_fg
                } else {
                    theme.muted
                })
                .when(!is_active, |d| d.hover(|s| s.text_color(theme.fg)))
                .cursor(CursorStyle::PointingHand)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(p) = &mut this.avatars.popover {
                        p.active_tab = tab;
                        p.show_profile_menu = false;
                        cx.notify();
                    }
                }))
                .child(label)
        };

        let tabs_row = div()
            .w_full()
            .p(px(3.))
            .rounded(px(8.))
            .bg(theme.control)
            .flex()
            .items_center()
            .gap(px(2.))
            .child(tab_btn(
                "tab-user-avatar",
                "User Avatar",
                AvatarPopoverTab::UserAvatar,
            ))
            .child(tab_btn(
                "tab-agent-avatar",
                "Agent Avatar",
                AvatarPopoverTab::AgentAvatar,
            ))
            .child(tab_btn(
                "tab-chat-sizes",
                "Chat Sizes",
                AvatarPopoverTab::ChatSizes,
            ));

        let body: AnyElement = match active_tab {
            AvatarPopoverTab::UserAvatar => {
                self.render_avatar_crop_tab(&pop.user_draft, true, pop, cx)
            }
            AvatarPopoverTab::AgentAvatar => {
                self.render_avatar_crop_tab(&pop.agent_draft, false, pop, cx)
            }
            AvatarPopoverTab::ChatSizes => self.render_chat_sizes_tab(pop, cx),
        };

        deferred(
            div()
                .id("avatar-popover-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.close_avatar_popover_with_window(Some(window), cx);
                    }),
                )
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                    let Some(pop) = &mut this.avatars.popover else {
                        return;
                    };
                    if let Some(last) = pop.dragging_crop_last {
                        let dx: f32 = (ev.position.x - last.x).into();
                        let dy: f32 = (ev.position.y - last.y).into();
                        pop.dragging_crop_last = Some(ev.position);
                        let draft = match pop.active_tab {
                            AvatarPopoverTab::UserAvatar => &mut pop.user_draft,
                            AvatarPopoverTab::AgentAvatar => &mut pop.agent_draft,
                            AvatarPopoverTab::ChatSizes => return,
                        };
                        if draft.preview_image.is_none() {
                            return;
                        }
                        draft.offset_x += dx;
                        draft.offset_y += dy;
                        draft.clamp_offsets();
                        draft.dirty = true;
                        draft.reset_to_default = false;
                        cx.notify();
                    } else if pop.dragging_zoom {
                        let b = pop.zoom_track_bounds.get();
                        if b.size.width > px(1.) {
                            let frac =
                                ((ev.position.x - b.origin.x) / b.size.width).clamp(0.0, 1.0);
                            let zoom = MIN_ZOOM + frac * (MAX_ZOOM - MIN_ZOOM);
                            let draft = match pop.active_tab {
                                AvatarPopoverTab::UserAvatar => &mut pop.user_draft,
                                AvatarPopoverTab::AgentAvatar => &mut pop.agent_draft,
                                AvatarPopoverTab::ChatSizes => return,
                            };
                            if draft.preview_image.is_none() {
                                return;
                            }
                            draft.zoom = zoom;
                            draft.clamp_offsets();
                            draft.dirty = true;
                            draft.reset_to_default = false;
                            cx.notify();
                        }
                    } else if pop.dragging_size {
                        let b = pop.size_track_bounds.get();
                        if b.size.width > px(1.) {
                            let frac =
                                ((ev.position.x - b.origin.x) / b.size.width).clamp(0.0, 1.0);
                            pop.avatar_size = (MIN_AVATAR_SIZE
                                + frac * (MAX_AVATAR_SIZE - MIN_AVATAR_SIZE))
                                .round();
                            cx.notify();
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        if let Some(pop) = &mut this.avatars.popover {
                            pop.dragging_crop_last = None;
                            pop.dragging_zoom = false;
                            pop.dragging_size = false;
                        }
                    }),
                )
                .child(
                    anchored()
                        .position(pop.anchor)
                        .snap_to_window_with_margin(px(12.))
                        .child(
                            div()
                                .id("avatar-settings-popover")
                                .debug_selector(|| "avatar-settings-popover".to_string())
                                .track_focus(&pop.focus_handle)
                                .w(px(300.))
                                .p(px(12.))
                                .rounded(px(12.))
                                .bg(theme.surface)
                                .shadow_lg()
                                .occlude()
                                .on_mouse_down_out(cx.listener(
                                    |this, ev: &gpui::MouseDownEvent, _, cx| {
                                        if this
                                            .avatars
                                            .popover
                                            .as_ref()
                                            .is_some_and(|p| p.show_profile_menu)
                                        {
                                            return;
                                        }
                                        let vp = this.list_state.viewport_bounds();
                                        if f32::from(vp.size.width) > 1.0
                                            && f32::from(vp.size.height) > 1.0
                                            && vp.contains(&ev.position)
                                        {
                                            return;
                                        }
                                        this.close_avatar_popover(cx);
                                    },
                                ))
                                .flex()
                                .flex_col()
                                .gap(px(10.))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(p) = &mut this.avatars.popover
                                            && p.show_profile_menu
                                        {
                                            p.show_profile_menu = false;
                                            cx.notify();
                                        }
                                    }),
                                )
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .child(tabs_row)
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(AVATAR_POPOVER_BODY_HEIGHT))
                                        .flex()
                                        .flex_col()
                                        .child(body),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .pt(px(8.))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .id("avatar-cancel-btn")
                                                .px(px(12.))
                                                .py(px(6.))
                                                .rounded(px(7.))
                                                .bg(theme.control)
                                                .hover(|s| s.bg(theme.hover))
                                                .cursor(CursorStyle::PointingHand)
                                                .text_size(aera_ui::rem_px(12.))
                                                .text_color(theme.fg)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_avatar_popover_with_window(
                                                        Some(window),
                                                        cx,
                                                    );
                                                }))
                                                .child("Cancel"),
                                        )
                                        .child(
                                            div()
                                                .id("avatar-save-btn")
                                                .px(px(14.))
                                                .py(px(6.))
                                                .rounded(px(7.))
                                                .bg(theme.accent)
                                                .hover(|s| s.bg(theme.accent_hover))
                                                .cursor(CursorStyle::PointingHand)
                                                .text_size(aera_ui::rem_px(12.))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.accent_fg)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.save_avatar_popover(Some(window), cx);
                                                }))
                                                .child("Save Settings"),
                                        ),
                                ),
                        ),
                ),
        )
        .into_any_element()
    }

    fn render_avatar_crop_tab(
        &self,
        draft: &AvatarEditDraft,
        is_user: bool,
        pop: &AvatarPopoverState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let (scaled_w, scaled_h) = draft.scaled_preview_size();
        let img_left = (CROP_BOX_PX - scaled_w) * 0.5 + draft.offset_x;
        let img_top = (CROP_BOX_PX - scaled_h) * 0.5 + draft.offset_y;
        let zoom_pct = (draft.zoom * 100.0).round() as u32;
        let zoom_frac = ((draft.zoom - MIN_ZOOM) / (MAX_ZOOM - MIN_ZOOM)).clamp(0.0, 1.0);
        let zoom_bounds_canvas = pop.zoom_track_bounds.clone();
        let zoom_bounds_click = pop.zoom_track_bounds.clone();

        let selected_label = self
            .avatars
            .available_profiles
            .iter()
            .find(|(id, _)| id == &pop.selected_agent_id)
            .map_or_else(
                || {
                    if pop.selected_agent_id == ALL_AGENTS_AVATAR_ID {
                        ALL_AGENTS_AVATAR_LABEL.to_string()
                    } else {
                        self.avatars.agent_label.clone()
                    }
                },
                |(_, label)| label.clone(),
            );

        let profile_row = (!is_user && !self.avatars.available_profiles.is_empty()).then(|| {
            div()
                .relative()
                .w_full()
                .h(px(26.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(aera_ui::rem_px(11.5))
                        .text_color(theme.muted)
                        .child("Agent Profile:"),
                )
                .child(
                    div()
                        .id("avatar-profile-dropdown")
                        .debug_selector(|| "avatar-profile-dropdown".to_string())
                        .flex_1()
                        .min_w_0()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(theme.control)
                        .hover(|s| s.bg(theme.hover))
                        .cursor(CursorStyle::PointingHand)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(4.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.avatars.popover {
                                p.show_profile_menu = !p.show_profile_menu;
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .text_size(aera_ui::rem_px(11.5))
                                .text_color(theme.fg)
                                .truncate()
                                .child(selected_label),
                        )
                        .child(
                            div()
                                .text_size(aera_ui::rem_px(10.))
                                .text_color(theme.muted)
                                .child("▾"),
                        ),
                )
                .when(pop.show_profile_menu, |d| {
                    let items: Vec<_> = self
                        .avatars
                        .available_profiles
                        .iter()
                        .enumerate()
                        .map(|(ix, (pid, plabel))| {
                            let pid_click = pid.clone();
                            let is_all_row = pid == ALL_AGENTS_AVATAR_ID;
                            let is_sel = pid == &pop.selected_agent_id;
                            let item = div()
                                .id(("avatar-prof-item", ix))
                                .w_full()
                                .px(px(8.))
                                .py(px(5.))
                                .rounded(px(5.))
                                .bg(if is_sel {
                                    theme.hover
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(theme.hover))
                                .cursor(CursorStyle::PointingHand)
                                .text_size(aera_ui::rem_px(11.5))
                                .when(is_all_row, |d| d.font_weight(gpui::FontWeight::MEDIUM))
                                .text_color(if is_sel { theme.accent } else { theme.fg })
                                .truncate()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let keep_draft = this
                                        .avatars
                                        .popover
                                        .as_ref()
                                        .is_some_and(|p| p.agent_draft.dirty);
                                    let path = (!keep_draft)
                                        .then(|| {
                                            resolve_agent_avatar_path(
                                                &this.avatars.saved_agent_paths,
                                                &pid_click,
                                            )
                                            .cloned()
                                        })
                                        .flatten();
                                    let in_memory_bytes = (!keep_draft
                                        && (pid_click == this.avatars.agent_id
                                            || (pid_click == ALL_AGENTS_AVATAR_ID
                                                && !this
                                                    .avatars
                                                    .saved_agent_paths
                                                    .contains_key(&this.avatars.agent_id))))
                                    .then(|| this.avatars.agent_avatar_bytes.clone())
                                    .flatten();
                                    if let Some(p) = &mut this.avatars.popover {
                                        p.selected_agent_id.clone_from(&pid_click);
                                        p.show_profile_menu = false;
                                        if !keep_draft {
                                            p.agent_draft = AvatarEditDraft::empty_default();
                                        }
                                        cx.notify();
                                    }
                                    if !keep_draft {
                                        if let Some(bytes) = in_memory_bytes {
                                            let selected_id = pid_click.clone();
                                            cx.spawn(async move |this, cx| {
                                                let draft = cx
                                                    .background_executor()
                                                    .spawn(async move {
                                                        AvatarEditDraft::from_bytes(
                                                            bytes.as_ref().clone(),
                                                        )
                                                    })
                                                    .await;
                                                let _ = this.update(cx, |view, cx| {
                                                    if let Some(p) = &mut view.avatars.popover
                                                        && p.selected_agent_id == selected_id
                                                        && !p.agent_draft.dirty
                                                        && !p.agent_draft.reset_to_default
                                                    {
                                                        p.agent_draft = draft;
                                                        cx.notify();
                                                    }
                                                });
                                            })
                                            .detach();
                                        } else if let Some(read_path) = path {
                                            let selected_id = pid_click.clone();
                                            cx.spawn(async move |this, cx| {
                                                let draft = cx
                                                    .background_executor()
                                                    .spawn(async move {
                                                        load_avatar_draft_from_path(&read_path)
                                                    })
                                                    .await;
                                                let _ = this.update(cx, |view, cx| {
                                                    if let Some(p) = &mut view.avatars.popover
                                                        && p.selected_agent_id == selected_id
                                                        && !p.agent_draft.dirty
                                                        && !p.agent_draft.reset_to_default
                                                    {
                                                        p.agent_draft = draft;
                                                        cx.notify();
                                                    }
                                                });
                                            })
                                            .detach();
                                        }
                                    }
                                }))
                                .child(plabel.clone());
                            if is_all_row && self.avatars.available_profiles.len() > 1 {
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(item)
                                    .child(div().w_full().h(px(1.)).my(px(2.)).bg(theme.border))
                                    .into_any_element()
                            } else {
                                item.into_any_element()
                            }
                        })
                        .collect();
                    d.child(
                        deferred(
                            div()
                                .id("avatar-profile-menu")
                                .debug_selector(|| "avatar-profile-menu".to_string())
                                .occlude()
                                .absolute()
                                .bottom(px(28.))
                                .right_0()
                                .w(px(200.))
                                .max_h(px(220.))
                                .overflow_y_scroll()
                                .p(px(4.))
                                .rounded(px(8.))
                                .bg(theme.bg)
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .children(items),
                        )
                        .with_priority(1),
                    )
                })
        });

        div()
            .w_full()
            .h_full()
            .pt(px(3.))
            .flex()
            .flex_col()
            .items_center()
            .justify_start()
            .gap(px(10.))
            .child(
                div()
                    .id("avatar-crop-box")
                    .debug_selector(|| "avatar-crop-box".to_string())
                    .relative()
                    .w(px(CROP_BOX_PX))
                    .h(px(CROP_BOX_PX))
                    .flex_shrink_0()
                    .rounded(px(12.))
                    .overflow_hidden()
                    .bg(theme.control)
                    .cursor(if draft.preview_image.is_some() {
                        CursorStyle::OpenHand
                    } else {
                        CursorStyle::Arrow
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, _| {
                            if let Some(p) = &mut this.avatars.popover {
                                let has_img = match p.active_tab {
                                    AvatarPopoverTab::UserAvatar => {
                                        p.user_draft.preview_image.is_some()
                                    }
                                    AvatarPopoverTab::AgentAvatar => {
                                        p.agent_draft.preview_image.is_some()
                                    }
                                    AvatarPopoverTab::ChatSizes => false,
                                };
                                if has_img {
                                    p.dragging_crop_last = Some(ev.position);
                                }
                            }
                        }),
                    )
                    .child(if let Some(preview) = &draft.preview_image {
                        div()
                            .absolute()
                            .left(px(img_left))
                            .top(px(img_top))
                            .w(px(scaled_w))
                            .h(px(scaled_h))
                            .child(img(preview.clone()).w(px(scaled_w)).h(px(scaled_h)))
                            .into_any_element()
                    } else {
                        div()
                            .absolute()
                            .left(px((CROP_BOX_PX - CROP_CIRCLE_PX) * 0.5))
                            .top(px((CROP_BOX_PX - CROP_CIRCLE_PX) * 0.5))
                            .child(if is_user {
                                render_default_user_avatar(CROP_CIRCLE_PX, theme)
                            } else {
                                render_default_agent_avatar(CROP_CIRCLE_PX, theme)
                            })
                            .into_any_element()
                    })
                    .child(
                        div()
                            .absolute()
                            .left(px((CROP_BOX_PX - CROP_CIRCLE_PX) * 0.5))
                            .top(px((CROP_BOX_PX - CROP_CIRCLE_PX) * 0.5))
                            .w(px(CROP_CIRCLE_PX))
                            .h(px(CROP_CIRCLE_PX))
                            .rounded_full()
                            .border_2()
                            .border_color(gpui::rgba(0xFFFFFFAA)),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("zoom-out-btn")
                            .w(px(20.))
                            .text_center()
                            .cursor(CursorStyle::PointingHand)
                            .text_size(aera_ui::rem_px(14.))
                            .text_color(theme.muted)
                            .hover(|s| s.text_color(theme.fg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = &mut this.avatars.popover {
                                    let d = if p.active_tab == AvatarPopoverTab::UserAvatar {
                                        &mut p.user_draft
                                    } else {
                                        &mut p.agent_draft
                                    };
                                    if d.preview_image.is_none() {
                                        return;
                                    }
                                    d.zoom = (d.zoom - 0.15).clamp(MIN_ZOOM, MAX_ZOOM);
                                    d.clamp_offsets();
                                    d.dirty = true;
                                    d.reset_to_default = false;
                                    cx.notify();
                                }
                            }))
                            .child("−"),
                    )
                    .child(
                        div()
                            .id("zoom-slider-track")
                            .relative()
                            .flex_1()
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .cursor(CursorStyle::PointingHand)
                            .child(
                                canvas(
                                    move |bounds, _, _| zoom_bounds_canvas.set(bounds),
                                    |_, (), _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    let b = zoom_bounds_click.get();
                                    if let Some(p) = &mut this.avatars.popover {
                                        p.dragging_zoom = true;
                                        if b.size.width > px(1.) {
                                            let frac = ((ev.position.x - b.origin.x)
                                                / b.size.width)
                                                .clamp(0.0, 1.0);
                                            let d = if p.active_tab == AvatarPopoverTab::UserAvatar
                                            {
                                                &mut p.user_draft
                                            } else {
                                                &mut p.agent_draft
                                            };
                                            if d.preview_image.is_none() {
                                                p.dragging_zoom = false;
                                                return;
                                            }
                                            d.zoom = MIN_ZOOM + frac * (MAX_ZOOM - MIN_ZOOM);
                                            d.clamp_offsets();
                                            d.dirty = true;
                                            d.reset_to_default = false;
                                        }
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(4.))
                                    .rounded_full()
                                    .bg(theme.control)
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(zoom_frac))
                                            .rounded_full()
                                            .bg(theme.accent),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(-5.))
                                            .left(gpui::relative(zoom_frac))
                                            .ml(px(-7.))
                                            .w(px(14.))
                                            .h(px(14.))
                                            .rounded_full()
                                            .bg(theme.fg)
                                            .shadow_sm(),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("zoom-in-btn")
                            .w(px(20.))
                            .text_center()
                            .cursor(CursorStyle::PointingHand)
                            .text_size(aera_ui::rem_px(14.))
                            .text_color(theme.muted)
                            .hover(|s| s.text_color(theme.fg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = &mut this.avatars.popover {
                                    let d = if p.active_tab == AvatarPopoverTab::UserAvatar {
                                        &mut p.user_draft
                                    } else {
                                        &mut p.agent_draft
                                    };
                                    if d.preview_image.is_none() {
                                        return;
                                    }
                                    d.zoom = (d.zoom + 0.15).clamp(MIN_ZOOM, MAX_ZOOM);
                                    d.clamp_offsets();
                                    d.dirty = true;
                                    d.reset_to_default = false;
                                    cx.notify();
                                }
                            }))
                            .child("+"),
                    )
                    .child(
                        div()
                            .w(px(36.))
                            .text_right()
                            .text_size(aera_ui::rem_px(11.))
                            .text_color(theme.muted)
                            .child(format!("{zoom_pct}%")),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("choose-image-btn")
                            .debug_selector(|| "choose-image-btn".to_string())
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .bg(theme.control)
                            .hover(|s| s.bg(theme.hover))
                            .cursor(CursorStyle::PointingHand)
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(theme.fg)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_avatar_image(cx);
                            }))
                            .child("Choose Image…"),
                    )
                    .child(
                        div()
                            .id("flip-avatar-btn")
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .bg(theme.control)
                            .hover(|s| s.bg(theme.hover))
                            .cursor(CursorStyle::PointingHand)
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(theme.fg)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = &mut this.avatars.popover {
                                    let d = if p.active_tab == AvatarPopoverTab::UserAvatar {
                                        &mut p.user_draft
                                    } else {
                                        &mut p.agent_draft
                                    };
                                    d.toggle_flip();
                                    cx.notify();
                                }
                            }))
                            .child("Flip"),
                    )
                    .child(
                        div()
                            .id("reset-avatar-btn")
                            .px(px(6.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .hover(|s| s.bg(theme.hover).text_color(theme.fg))
                            .cursor(CursorStyle::PointingHand)
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(theme.muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = &mut this.avatars.popover {
                                    let mut d = AvatarEditDraft::empty_default();
                                    d.reset_to_default = true;
                                    if p.active_tab == AvatarPopoverTab::UserAvatar {
                                        p.user_draft = d;
                                    } else {
                                        p.agent_draft = d;
                                    }
                                    cx.notify();
                                }
                            }))
                            .child("Reset"),
                    ),
            )
            .when_some(profile_row, gpui::ParentElement::child)
            .into_any_element()
    }

    fn render_chat_sizes_tab(
        &self,
        pop: &AvatarPopoverState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let size = sanitize_avatar_size(pop.avatar_size.round(), self.avatars.size);
        let size_frac =
            ((size - MIN_AVATAR_SIZE) / (MAX_AVATAR_SIZE - MIN_AVATAR_SIZE)).clamp(0.0, 1.0);
        let size_bounds_canvas = pop.size_track_bounds.clone();
        let size_bounds_click = pop.size_track_bounds.clone();

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(theme.bg)
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.dim)
                            .child("LIVE CHAT PREVIEW"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .w(px(size))
                                            .h(px(size))
                                            .rounded_full()
                                            .overflow_hidden()
                                            .flex_shrink_0()
                                            .child(
                                                if let Some(preview) = &pop.user_draft.preview_image
                                                {
                                                    img(preview.clone())
                                                        .w(px(size))
                                                        .h(px(size))
                                                        .rounded_full()
                                                        .into_any_element()
                                                } else {
                                                    render_default_user_avatar(size, theme)
                                                },
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(12.))
                                            .text_color(theme.fg)
                                            .child("User message appearance"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .w(px(size))
                                            .h(px(size))
                                            .rounded_full()
                                            .overflow_hidden()
                                            .flex_shrink_0()
                                            .child(
                                                if let Some(preview) =
                                                    &pop.agent_draft.preview_image
                                                {
                                                    img(preview.clone())
                                                        .w(px(size))
                                                        .h(px(size))
                                                        .rounded_full()
                                                        .into_any_element()
                                                } else {
                                                    render_default_agent_avatar(size, theme)
                                                },
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(12.))
                                            .text_color(theme.text)
                                            .truncate()
                                            .child(format!(
                                                "{} response",
                                                self.avatars.agent_label
                                            )),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(theme.muted)
                            .child("Avatar Size:"),
                    )
                    .child(
                        div()
                            .id("size-slider-track")
                            .relative()
                            .flex_1()
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .cursor(CursorStyle::PointingHand)
                            .child(
                                canvas(
                                    move |bounds, _, _| size_bounds_canvas.set(bounds),
                                    |_, (), _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    let b = size_bounds_click.get();
                                    if let Some(p) = &mut this.avatars.popover {
                                        p.dragging_size = true;
                                        if b.size.width > px(1.) {
                                            let frac = ((ev.position.x - b.origin.x)
                                                / b.size.width)
                                                .clamp(0.0, 1.0);
                                            p.avatar_size = (MIN_AVATAR_SIZE
                                                + frac * (MAX_AVATAR_SIZE - MIN_AVATAR_SIZE))
                                                .round();
                                        }
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(4.))
                                    .rounded_full()
                                    .bg(theme.control)
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(size_frac))
                                            .rounded_full()
                                            .bg(theme.accent),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(-5.))
                                            .left(gpui::relative(size_frac))
                                            .ml(px(-7.))
                                            .w(px(14.))
                                            .h(px(14.))
                                            .rounded_full()
                                            .bg(theme.fg)
                                            .shadow_sm(),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w(px(38.))
                            .text_right()
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(theme.fg)
                            .child(format!("{} px", size as u32)),
                    ),
            )
            .child(
                div().w_full().flex_shrink_0().flex().justify_end().child(
                    div()
                        .id("reset-size-btn")
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .hover(|s| s.bg(theme.hover).text_color(theme.fg))
                        .cursor(CursorStyle::PointingHand)
                        .text_size(aera_ui::rem_px(11.))
                        .text_color(theme.muted)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.avatars.popover {
                                p.avatar_size = DEFAULT_AVATAR_SIZE;
                                cx.notify();
                            }
                        }))
                        .child(format!(
                            "Reset size to default ({} px)",
                            DEFAULT_AVATAR_SIZE as u32
                        )),
                ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_default_user_draft_has_no_embedded_photo_and_flip_is_noop() {
        let mut draft = AvatarEditDraft::empty_default();
        assert!(draft.preview_image.is_none());
        assert_eq!(draft.bytes, [] as [u8; 0]);
        draft.toggle_flip();
        assert!(!draft.flipped);
        assert!(!draft.dirty);
    }

    #[test]
    fn crop_and_flip_produce_256x256_png() {
        let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([40, 120, 220, 255]));
        let mut raw_png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut raw_png), image::ImageFormat::Png)
            .expect("encode synthetic test png");
        let mut draft = AvatarEditDraft::from_bytes(raw_png);
        draft.zoom = 1.5;
        draft.offset_x = 12.0;
        draft.offset_y = -8.0;
        draft.clamp_offsets();
        draft.toggle_flip();
        assert!(draft.flipped);
        assert!(draft.dirty);

        let png = render_cropped_png(&draft).expect("crop png");
        let decoded = image::load_from_memory(&png).expect("decode cropped");
        assert_eq!(decoded.width(), OUTPUT_AVATAR_PX);
        assert_eq!(decoded.height(), OUTPUT_AVATAR_PX);
    }

    #[test]
    fn sanitize_avatar_size_guards_non_finite_values() {
        assert_eq!(
            sanitize_avatar_size(f32::NAN, 40.0).to_bits(),
            40.0_f32.to_bits()
        );
        assert_eq!(
            sanitize_avatar_size(f32::INFINITY, 40.0).to_bits(),
            40.0_f32.to_bits()
        );
        assert_eq!(
            sanitize_avatar_size(f32::NEG_INFINITY, 40.0).to_bits(),
            40.0_f32.to_bits()
        );
        assert_eq!(
            sanitize_avatar_size(f32::NAN, f32::NAN).to_bits(),
            DEFAULT_AVATAR_SIZE.to_bits()
        );
        assert_eq!(
            sanitize_avatar_size(10.0, 40.0).to_bits(),
            MIN_AVATAR_SIZE.to_bits()
        );
        assert_eq!(
            sanitize_avatar_size(100.0, 40.0).to_bits(),
            MAX_AVATAR_SIZE.to_bits()
        );
        assert_eq!(
            sanitize_avatar_size(36.0, 40.0).to_bits(),
            36.0_f32.to_bits()
        );
    }
}
