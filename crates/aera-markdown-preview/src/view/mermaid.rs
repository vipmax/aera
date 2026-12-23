use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use aera_mermaid::{
    AccentColor, MERMAID_ZOOM_SNAP_CLICK, MERMAID_ZOOM_SNAP_GESTURE, MERMAID_ZOOM_STEP,
    MermaidDiagramKey, MermaidRenderStatus, MermaidTheme, apply_anchored_scroll_x_for_zoom,
    is_supported_diagram_type, mermaid_base_size, mermaid_zoom_label, mermaid_zoom_percent,
    parse_mermaid_info, sanitize_mermaid_zoom, solve_anchored_y_for_zoom, step_mermaid_zoom,
    text_color_for_background, zoom_factor_from_pinch, zoom_factor_from_scroll_pixels,
};
use aera_ui::MONOSPACE_FONT as CODE_FONT;
use gpui::{
    AnyElement, Context, CursorStyle, Hsla, ImageSource, InteractiveElement as _, IntoElement as _,
    MouseButton, ObjectFit, OngoingScroll, ParentElement as _, PinchEvent, Pixels, Point, Rgba,
    ScrollEvent, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Task, TouchPhase, Window, div, font, img, point, prelude::FluentBuilder as _,
    px,
};

use super::MarkdownPreviewView;
use crate::theme::MarkdownPreviewTheme;

const MERMAID_RERASTER_DEBOUNCE: Duration = Duration::from_millis(150);
const MD_MERMAID_PAD_X: f32 = 12.0;
const MD_MERMAID_PAD_TOP: f32 = 12.0;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HorizontalScrollFilter {
    ongoing: OngoingScroll,
    locked_horizontal: bool,
}

impl HorizontalScrollFilter {
    pub(super) fn should_stop_propagation(
        &mut self,
        event: &ScrollEvent,
        line_height: Pixels,
    ) -> bool {
        let mut delta = event
            .delta
            .pixel_delta(line_height, gpui::size(line_height, line_height));
        if event.delta.precise() {
            self.ongoing.filter(&mut delta, event.touch_phase);
            if matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                let was_horizontal = self.locked_horizontal;
                self.locked_horizontal = false;
                return was_horizontal || delta.x.abs() > delta.y.abs();
            }
            if delta.x != px(0.0) || delta.y != px(0.0) {
                let is_horizontal = delta.x.abs() > delta.y.abs();
                self.locked_horizontal = is_horizontal;
                return is_horizontal;
            }
            if event.touch_phase == TouchPhase::Started {
                self.locked_horizontal = false;
                return false;
            }
            self.locked_horizontal
        } else {
            self.locked_horizontal = false;
            delta.x.abs() > delta.y.abs()
        }
    }
}

#[derive(Debug)]
pub(super) struct MermaidBlockState {
    pub(super) showing_code: bool,
    pub(super) zoom: f32,
    pub(super) scroll_handle: ScrollHandle,
    pub(super) scroll_filter: HorizontalScrollFilter,
    pub(super) debounce_task: Option<Task<()>>,
    pub(super) pending_parent_y_anchor: Option<(f32, f32)>,
    cached_key: Option<MermaidDiagramKey>,
    zoom_label_pct: u32,
    zoom_label: SharedString,
}

impl Default for MermaidBlockState {
    fn default() -> Self {
        Self {
            showing_code: false,
            zoom: 1.0,
            scroll_handle: ScrollHandle::new(),
            scroll_filter: HorizontalScrollFilter::default(),
            debounce_task: None,
            pending_parent_y_anchor: None,
            cached_key: None,
            zoom_label_pct: 100,
            zoom_label: SharedString::new_static("100%"),
        }
    }
}

impl MermaidBlockState {
    fn resolve_key(&mut self, code: &str, scale_pct: u32, theme_fp: u64) -> MermaidDiagramKey {
        if let Some(ref key) = self.cached_key
            && key.matches(code, scale_pct, theme_fp)
        {
            return key.clone();
        }
        let key = MermaidDiagramKey::new(SharedString::from(code), scale_pct, theme_fp);
        self.cached_key = Some(key.clone());
        key
    }

    fn zoom_label(&mut self, zoom: f32) -> SharedString {
        let pct = mermaid_zoom_percent(zoom);
        if pct != self.zoom_label_pct {
            self.zoom_label_pct = pct;
            self.zoom_label = mermaid_zoom_label(pct);
        }
        self.zoom_label.clone()
    }
}

fn overlay_color(bg: Hsla, fg: Hsla, alpha: f32) -> Hsla {
    let b = Rgba::from(bg);
    let f = Rgba::from(fg);
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    Rgba {
        r: f.r * a + b.r * inv,
        g: f.g * a + b.g * inv,
        b: f.b * a + b.b * inv,
        a: 1.0,
    }
    .into()
}

pub(super) fn mermaid_theme_from_preview(theme: &MarkdownPreviewTheme) -> MermaidTheme {
    let bg = theme.code_bg;
    let primary_color = theme.surface_elevated;
    let secondary_tint = if theme.is_dark { 0.14 } else { 0.12 };
    let note_tint = if theme.is_dark { 0.16 } else { 0.18 };
    let accent_tint = if theme.is_dark { 0.24 } else { 0.18 };

    let branch_colors: [Hsla; 8] = [
        theme.accent,
        theme.alert_note,
        theme.alert_tip,
        theme.alert_important,
        theme.alert_warning,
        theme.alert_caution,
        theme.syn_string.into(),
        theme.syn_property.into(),
    ];
    let branch_label_colors = branch_colors.map(text_color_for_background);
    let accent_colors = branch_colors
        .into_iter()
        .map(|color| {
            let swatch_bg = overlay_color(bg, color, accent_tint);
            AccentColor {
                foreground: text_color_for_background(swatch_bg),
                background: swatch_bg,
            }
        })
        .collect();

    MermaidTheme {
        dark_mode: theme.is_dark,
        background: bg,
        primary_color,
        primary_text_color: text_color_for_background(primary_color),
        primary_border_color: theme.border,
        secondary_color: overlay_color(bg, theme.accent, secondary_tint),
        tertiary_color: theme.surface,
        line_color: theme.fg_muted,
        text_color: theme.fg,
        edge_label_background: bg,
        cluster_background: overlay_color(bg, theme.fg, 0.04),
        cluster_border: theme.border,
        note_background: overlay_color(bg, theme.alert_warning, note_tint),
        note_border: overlay_color(bg, theme.alert_warning, 0.55),
        actor_background: theme.surface_elevated,
        actor_border: theme.accent,
        activation_background: overlay_color(bg, theme.accent, 0.22),
        activation_border: theme.accent,
        git_branch_colors: branch_colors,
        git_branch_label_colors: branch_label_colors,
        er_attr_bg_odd: theme.surface,
        er_attr_bg_even: theme.surface_elevated,
        error_color: theme.alert_caution,
        warning_color: theme.alert_warning,
        accent_colors,
        ..MermaidTheme::default()
    }
}

pub(super) fn is_mermaid_block(info: &str, code: &str) -> Option<u32> {
    let scale_pct = parse_mermaid_info(info)?;
    is_supported_diagram_type(code).then_some(scale_pct)
}

pub(super) fn collect_active_mermaid_keys(
    blocks: &[crate::parser::MdBlock],
    footnotes: &[crate::parser::MdBlock],
    theme_fp: u64,
    out: &mut HashSet<MermaidDiagramKey>,
) {
    fn visit(block: &crate::parser::MdBlock, theme_fp: u64, out: &mut HashSet<MermaidDiagramKey>) {
        match block {
            crate::parser::MdBlock::CodeBlock {
                info,
                code,
                fence_closed,
                ..
            } => {
                if *fence_closed && let Some(scale_pct) = is_mermaid_block(info, code) {
                    out.insert(MermaidDiagramKey::new(
                        SharedString::from(code.as_str()),
                        scale_pct,
                        theme_fp,
                    ));
                }
            }
            crate::parser::MdBlock::List { items, .. } => {
                for item in items {
                    for b in &item.blocks {
                        visit(b, theme_fp, out);
                    }
                }
            }
            crate::parser::MdBlock::BlockQuote { blocks, .. }
            | crate::parser::MdBlock::FootnoteDefinition { blocks, .. } => {
                for b in blocks {
                    visit(b, theme_fp, out);
                }
            }
            _ => {}
        }
    }

    for b in blocks {
        visit(b, theme_fp, out);
    }
    for b in footnotes {
        visit(b, theme_fp, out);
    }
}

impl MarkdownPreviewView {
    pub(super) fn prune_mermaid_cache_after_theme_change(&mut self, cx: &mut Context<Self>) {
        if !self.pending_mermaid_retain || self.mermaid_cache.has_pending() {
            return;
        }
        let mut active = HashSet::new();
        collect_active_mermaid_keys(
            &self.document.blocks,
            &self.document.footnotes,
            self.mermaid_theme_fingerprint,
            &mut active,
        );
        self.mermaid_cache.retain(&active, cx);
        self.pending_mermaid_retain = false;
    }

    fn set_mermaid_showing_code(
        &mut self,
        block_id: usize,
        showing_code: bool,
        cx: &mut Context<Self>,
    ) {
        let state = self.mermaid_states.entry(block_id).or_default();
        if state.showing_code != showing_code {
            state.showing_code = showing_code;
            state.pending_parent_y_anchor = None;
            cx.notify();
        }
    }

    fn anchor_preview_scroll_for_zoom(
        &mut self,
        block_id: usize,
        key: &MermaidDiagramKey,
        anchor_pos: Option<Point<Pixels>>,
        old_zoom: f32,
        next_zoom: f32,
    ) {
        let Some(pos) = anchor_pos else {
            return;
        };
        let Some(base_size) = self.mermaid_cache.get(key).and_then(|e| e.natural_size()) else {
            return;
        };
        let Some(state) = self.mermaid_states.get_mut(&block_id) else {
            return;
        };
        apply_anchored_scroll_x_for_zoom(
            &state.scroll_handle,
            Some(pos.x),
            f32::from(base_size.width),
            MD_MERMAID_PAD_X,
            old_zoom,
            next_zoom,
        );

        let block_bounds = state.scroll_handle.bounds();
        if block_bounds.size.height <= px(1.0) {
            return;
        }
        let cur_parent_y = f32::from(self.scroll_handle.offset().y);
        let img_top = if let Some((pred_top, exp_parent_y)) = state.pending_parent_y_anchor {
            pred_top + (cur_parent_y - exp_parent_y)
        } else {
            f32::from(block_bounds.top()) + MD_MERMAID_PAD_TOP
        };
        let Some(anchored_y) = solve_anchored_y_for_zoom(
            img_top,
            f32::from(pos.y),
            f32::from(base_size.height),
            old_zoom,
            next_zoom,
        ) else {
            return;
        };

        let cur_max_y = f32::from(self.scroll_handle.max_offset().y);
        let desired_parent_y = if cur_max_y.is_finite() && cur_max_y > 0.5 {
            let new_max_y = (cur_max_y + (anchored_y.new_img_h - anchored_y.old_img_h)).max(0.0);
            (cur_parent_y - anchored_y.delta_y).clamp(-new_max_y, 0.0)
        } else {
            (cur_parent_y - anchored_y.delta_y).min(0.0)
        };
        if desired_parent_y.is_finite() {
            let cur_parent_x = self.scroll_handle.offset().x;
            self.scroll_handle
                .set_offset(point(cur_parent_x, px(desired_parent_y)));
            let applied_delta = desired_parent_y - cur_parent_y;
            state.pending_parent_y_anchor = Some((img_top + applied_delta, desired_parent_y));
        }
    }

    fn set_mermaid_zoom_exact(
        &mut self,
        block_id: usize,
        key: &MermaidDiagramKey,
        next_zoom: f32,
        cx: &mut Context<Self>,
    ) {
        let zoom = sanitize_mermaid_zoom(next_zoom);
        let (old_zoom, center) = {
            let state = self.mermaid_states.entry(block_id).or_default();
            let old_zoom = sanitize_mermaid_zoom(state.zoom);
            if (old_zoom - zoom).abs() < 0.001 {
                return;
            }
            state.zoom = zoom;
            state.debounce_task = None;
            let bounds = state.scroll_handle.bounds();
            let center = (bounds.size.width > px(1.0) && bounds.size.height > px(1.0))
                .then(|| bounds.center());
            (old_zoom, center)
        };
        self.anchor_preview_scroll_for_zoom(block_id, key, center, old_zoom, zoom);
        self.mermaid_cache.rerasterize(key, zoom, cx);
        cx.notify();
    }

    fn step_mermaid_zoom_click(
        &mut self,
        block_id: usize,
        key: &MermaidDiagramKey,
        factor: f32,
        cx: &mut Context<Self>,
    ) {
        let current = self.mermaid_states.get(&block_id).map_or(1.0, |s| s.zoom);
        let next_zoom = step_mermaid_zoom(current, factor, MERMAID_ZOOM_SNAP_CLICK);
        self.set_mermaid_zoom_exact(block_id, key, next_zoom, cx);
    }

    fn apply_mermaid_gesture_zoom(
        &mut self,
        block_id: usize,
        key: &MermaidDiagramKey,
        factor: f32,
        anchor_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let (old_zoom, next_zoom) = {
            let state = self.mermaid_states.entry(block_id).or_default();
            let old_zoom = sanitize_mermaid_zoom(state.zoom);
            let next_zoom = step_mermaid_zoom(old_zoom, factor, MERMAID_ZOOM_SNAP_GESTURE);
            if (old_zoom - next_zoom).abs() < 0.0005 {
                return;
            }
            state.zoom = next_zoom;
            let key_for_debounce = key.clone();
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(MERMAID_RERASTER_DEBOUNCE)
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if let Some(state) = view.mermaid_states.get_mut(&block_id) {
                        state.debounce_task = None;
                    }
                    view.mermaid_cache
                        .rerasterize(&key_for_debounce, next_zoom, cx);
                    cx.notify();
                });
            });
            state.debounce_task = Some(task);
            (old_zoom, next_zoom)
        };
        self.anchor_preview_scroll_for_zoom(block_id, key, anchor_pos, old_zoom, next_zoom);
        cx.notify();
    }

    fn handle_mermaid_pinch(
        &mut self,
        block_id: usize,
        key: &MermaidDiagramKey,
        ev: &PinchEvent,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if let Some(factor) = zoom_factor_from_pinch(ev.delta) {
            self.apply_mermaid_gesture_zoom(block_id, key, factor, Some(ev.position), cx);
        }
    }

    fn handle_mermaid_scroll_wheel(
        &mut self,
        block_id: usize,
        key: &MermaidDiagramKey,
        ev: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !ev.modifiers.platform && !ev.modifiers.control {
            if self.mermaid_states.get_mut(&block_id).is_some_and(|state| {
                f32::from(state.scroll_handle.max_offset().x) > 0.5
                    && state
                        .scroll_filter
                        .should_stop_propagation(ev, window.line_height())
            }) {
                cx.stop_propagation();
            }
            return;
        }
        cx.stop_propagation();
        let line_height = window.line_height();
        let notch_distance = line_height * 3.0;
        let delta_y = f32::from(
            ev.delta
                .pixel_delta(line_height, gpui::size(notch_distance, notch_distance))
                .y,
        );
        if let Some(factor) = zoom_factor_from_scroll_pixels(delta_y) {
            self.apply_mermaid_gesture_zoom(block_id, key, factor, Some(ev.position), cx);
        }
    }

    pub(super) fn render_mermaid_block(
        &mut self,
        block_id: usize,
        language: &str,
        code: &str,
        scale_pct: u32,
        fence_closed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !fence_closed {
            return self.render_plain_code_block(block_id, language, code, Some("Incomplete"), cx);
        }

        let theme_fp = self.mermaid_theme_fingerprint;
        let (showing_code, zoom, scroll_handle, key, zoom_label) = {
            let state = self.mermaid_states.entry(block_id).or_default();
            state.pending_parent_y_anchor = None;
            let showing_code = state.showing_code;
            let zoom = sanitize_mermaid_zoom(state.zoom);
            let scroll_handle = state.scroll_handle.clone();
            let key = state.resolve_key(code, scale_pct, theme_fp);
            let zoom_label = state.zoom_label(zoom);
            (showing_code, zoom, scroll_handle, key, zoom_label)
        };
        let theme = &self.theme;
        let entry = if showing_code {
            self.mermaid_cache.get(&key).cloned()
        } else {
            Some(self.mermaid_cache.get_or_spawn(
                key.clone(),
                zoom,
                Arc::clone(&self.mermaid_theme),
                cx,
            ))
        };

        let code_for_copy = key.contents.clone();

        let header = div()
            .w_full()
            .h(px(30.0))
            .px(px(12.0))
            .bg(theme.code_header_bg)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .font(font(CODE_FONT))
                            .text_color(theme.fg_dim)
                            .child("Mermaid"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .rounded(px(4.0))
                            .bg(theme.surface)
                            .p(px(2.0))
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id(("md-mermaid-mode-preview", block_id))
                                    .px(px(7.0))
                                    .py(px(1.5))
                                    .rounded(px(3.0))
                                    .cursor(CursorStyle::PointingHand)
                                    .text_xs()
                                    .when(!showing_code, |el| {
                                        el.bg(theme.surface_elevated).text_color(theme.fg)
                                    })
                                    .when(showing_code, |el| {
                                        el.text_color(theme.fg_muted)
                                            .hover(|s| s.bg(theme.surface_elevated))
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.set_mermaid_showing_code(block_id, false, cx);
                                    }))
                                    .child("Preview"),
                            )
                            .child(
                                div()
                                    .id(("md-mermaid-mode-code", block_id))
                                    .px(px(7.0))
                                    .py(px(1.5))
                                    .rounded(px(3.0))
                                    .cursor(CursorStyle::PointingHand)
                                    .text_xs()
                                    .when(showing_code, |el| {
                                        el.bg(theme.surface_elevated).text_color(theme.fg)
                                    })
                                    .when(!showing_code, |el| {
                                        el.text_color(theme.fg_muted)
                                            .hover(|s| s.bg(theme.surface_elevated))
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.set_mermaid_showing_code(block_id, true, cx);
                                    }))
                                    .child("Code"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when(!showing_code, |el| {
                        let key_out = key.clone();
                        let key_reset = key.clone();
                        let key_in = key.clone();
                        el.child(
                            div()
                                .id(("md-mermaid-zoom-out", block_id))
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.surface_elevated))
                                .text_xs()
                                .text_color(theme.fg_muted)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.step_mermaid_zoom_click(
                                        block_id,
                                        &key_out,
                                        1.0 / MERMAID_ZOOM_STEP,
                                        cx,
                                    );
                                }))
                                .child("−"),
                        )
                        .child(
                            div()
                                .id(("md-mermaid-zoom-reset", block_id))
                                .px(px(5.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.surface_elevated))
                                .text_xs()
                                .font(font(CODE_FONT))
                                .text_color(theme.fg_muted)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_mermaid_zoom_exact(block_id, &key_reset, 1.0, cx);
                                }))
                                .child(zoom_label),
                        )
                        .child(
                            div()
                                .id(("md-mermaid-zoom-in", block_id))
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.surface_elevated))
                                .text_xs()
                                .text_color(theme.fg_muted)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.step_mermaid_zoom_click(
                                        block_id,
                                        &key_in,
                                        MERMAID_ZOOM_STEP,
                                        cx,
                                    );
                                }))
                                .child("+"),
                        )
                    })
                    .child(self.render_copy_button(block_id, code_for_copy, cx)),
            );

        if showing_code {
            let code_body = self.render_code_body(block_id, language, code);
            return div()
                .w_full()
                .rounded(px(8.0))
                .bg(theme.code_bg)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(header)
                .child(code_body)
                .into_any_element();
        }

        let body: AnyElement = match entry.as_ref().map(|e| e.status()) {
            Some(
                MermaidRenderStatus::Ready {
                    image,
                    rasterized_scale,
                }
                | MermaidRenderStatus::Pending {
                    fallback: Some((image, rasterized_scale)),
                },
            ) => {
                let base_size = mermaid_base_size(&image, rasterized_scale);
                let display_w = f32::from(base_size.width) * zoom;
                let display_h = f32::from(base_size.height) * zoom;
                render_diagram_viewport(
                    block_id,
                    key.clone(),
                    image,
                    display_w,
                    display_h,
                    scroll_handle,
                    theme.scrollbar,
                    cx,
                )
            }
            Some(MermaidRenderStatus::Pending { fallback: None }) | None => div()
                .w_full()
                .px(px(14.0))
                .py(px(18.0))
                .text_xs()
                .text_color(theme.fg_muted)
                .child("Rendering Mermaid diagram…")
                .into_any_element(),
            Some(MermaidRenderStatus::Failed(err)) => {
                let code_body = self.render_code_body(block_id, language, code);
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .px(px(12.0))
                            .py(px(7.0))
                            .bg(theme.alert_caution.opacity(0.12))
                            .text_xs()
                            .text_color(theme.alert_caution)
                            .child(format!("Mermaid render error: {err}")),
                    )
                    .child(code_body)
                    .into_any_element()
            }
        };

        div()
            .w_full()
            .rounded(px(8.0))
            .bg(theme.code_bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn render_diagram_viewport(
    block_id: usize,
    key: MermaidDiagramKey,
    image: Arc<gpui::RenderImage>,
    display_w: f32,
    display_h: f32,
    scroll_handle: ScrollHandle,
    scrollbar_color: Hsla,
    cx: &mut Context<MarkdownPreviewView>,
) -> AnyElement {
    let w = if display_w.is_finite() {
        display_w.max(1.0)
    } else {
        1.0
    };
    let h = if display_h.is_finite() {
        display_h.max(1.0)
    } else {
        1.0
    };
    let key_for_scroll = key.clone();
    let key_for_pinch = key;
    div()
        .relative()
        .w_full()
        .debug_selector(move || format!("md-mermaid-{block_id}"))
        .child(
            div()
                .id(("md-mermaid-scroll", block_id))
                .flex()
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&scroll_handle)
                .on_scroll(cx.listener(move |this, ev: &ScrollEvent, window, cx| {
                    this.handle_mermaid_scroll_wheel(block_id, &key_for_scroll, ev, window, cx);
                }))
                .on_pinch(cx.listener(move |this, ev: &PinchEvent, _, cx| {
                    this.handle_mermaid_pinch(block_id, &key_for_pinch, ev, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .mx_auto()
                        .px(px(MD_MERMAID_PAD_X))
                        .pt(px(MD_MERMAID_PAD_TOP))
                        .pb(px(16.0))
                        .child(
                            div()
                                .flex_none()
                                .w(px(w))
                                .h(px(h))
                                .debug_selector(move || format!("md-mermaid-img-{block_id}"))
                                .child(
                                    img(ImageSource::Render(image))
                                        .w(px(w))
                                        .h(px(h))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        ),
                ),
        )
        .child(
            aera_ui::OverlayScrollbar::scroll_x(
                ("md-mermaid-scrollbar", block_id),
                scroll_handle,
                scrollbar_color,
            )
            .thumb_width(5.0)
            .inset_bottom(8.0)
            .inset_horizontal(6.0)
            .min_thumb(28.0)
            .always_visible(true),
        )
        .into_any_element()
}
