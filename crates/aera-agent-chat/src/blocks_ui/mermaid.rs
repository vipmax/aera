use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use aera_mermaid::{
    AccentColor, MERMAID_ZOOM_SNAP_CLICK, MERMAID_ZOOM_SNAP_GESTURE, MERMAID_ZOOM_STEP,
    MermaidDiagramKey, MermaidRenderStatus, MermaidTheme, apply_anchored_scroll_x_for_zoom,
    is_supported_diagram_type, mermaid_base_size, mermaid_zoom_label, mermaid_zoom_percent,
    parse_mermaid_info, sanitize_mermaid_zoom, solve_anchored_y_for_zoom, step_mermaid_zoom,
    text_color_for_background, zoom_factor_from_pinch, zoom_factor_from_scroll_pixels,
};
use gpui::{
    AnyElement, ClipboardItem, Context, CursorStyle, Hsla, ImageSource, MouseButton, ObjectFit,
    PinchEvent, Pixels, Point, Rgba, ScrollEvent, ScrollHandle, SharedString, StyledImage as _,
    Task, Window, div, img, prelude::*, px, svg,
};

use crate::chat_view::{ChatView, TableScrollEntry};
use crate::model::{ChatBlockItem, CodeBlock};
use crate::selection::{ResolvedSelection, SelectableText};
use crate::theme::{COPY_SVG, ChatTheme};

const MERMAID_RERASTER_DEBOUNCE: Duration = Duration::from_millis(150);
const CHAT_MERMAID_PAD_X: f32 = 4.0;
const CHAT_MERMAID_PAD_TOP: f32 = 8.0;

#[derive(Debug)]
pub(crate) struct MermaidBlockViewState {
    pub(crate) showing_code: bool,
    pub(crate) zoom: f32,
    pub(crate) scroll: TableScrollEntry,
    pub(crate) debounce_task: Option<Task<()>>,
    pub(crate) awaiting_render: Option<MermaidDiagramKey>,
    cached_key: Option<MermaidDiagramKey>,
    zoom_label_pct: u32,
    zoom_label: SharedString,
}

impl Default for MermaidBlockViewState {
    fn default() -> Self {
        Self {
            showing_code: false,
            zoom: 1.0,
            scroll: TableScrollEntry::new(),
            debounce_task: None,
            awaiting_render: None,
            cached_key: None,
            zoom_label_pct: 100,
            zoom_label: SharedString::new_static("100%"),
        }
    }
}

impl MermaidBlockViewState {
    pub(crate) fn resolve_key(
        &mut self,
        code: &str,
        scale_pct: u32,
        theme_fp: u64,
    ) -> MermaidDiagramKey {
        if let Some(ref key) = self.cached_key
            && key.matches(code, scale_pct, theme_fp)
        {
            return key.clone();
        }
        let key = MermaidDiagramKey::new(SharedString::from(code), scale_pct, theme_fp);
        self.cached_key = Some(key.clone());
        key
    }

    pub(crate) fn zoom_label(&mut self, zoom: f32) -> SharedString {
        let pct = mermaid_zoom_percent(zoom);
        if pct != self.zoom_label_pct {
            self.zoom_label_pct = pct;
            self.zoom_label = mermaid_zoom_label(pct);
        }
        self.zoom_label.clone()
    }
}

fn opaque_over(base: Hsla, top: Hsla) -> Hsla {
    let b = Rgba::from(base);
    let t = Rgba::from(top);
    let a = t.a.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    Rgba {
        r: t.r * a + b.r * inv,
        g: t.g * a + b.g * inv,
        b: t.b * a + b.b * inv,
        a: 1.0,
    }
    .into()
}

fn tint_color(bg: Hsla, tint: Hsla, alpha: f32) -> Hsla {
    let b = Rgba::from(bg);
    let f = Rgba::from(tint);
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

pub(crate) fn mermaid_theme_from_chat(theme: &ChatTheme) -> MermaidTheme {
    let card_bg = opaque_over(theme.bg, theme.surface);
    let primary_color = opaque_over(card_bg, theme.surface_elevated);
    let secondary_tint = if theme.is_dark { 0.14 } else { 0.12 };
    let note_tint = if theme.is_dark { 0.16 } else { 0.18 };
    let accent_tint = if theme.is_dark { 0.24 } else { 0.18 };

    let branch_colors: [Hsla; 8] = [
        theme.accent,
        theme.info,
        theme.success,
        theme.purple,
        theme.danger,
        theme.syntax.syn_keyword.into(),
        theme.syntax.syn_string.into(),
        theme.syntax.syn_property.into(),
    ];
    let branch_label_colors = branch_colors.map(text_color_for_background);
    let accent_colors = branch_colors
        .into_iter()
        .map(|color| {
            let swatch_bg = tint_color(card_bg, color, accent_tint);
            AccentColor {
                foreground: text_color_for_background(swatch_bg),
                background: swatch_bg,
            }
        })
        .collect();

    MermaidTheme {
        dark_mode: theme.is_dark,
        background: card_bg,
        primary_color,
        primary_text_color: text_color_for_background(primary_color),
        primary_border_color: opaque_over(card_bg, theme.border_strong),
        secondary_color: tint_color(card_bg, theme.accent, secondary_tint),
        tertiary_color: opaque_over(card_bg, theme.control),
        line_color: theme.muted,
        text_color: theme.fg,
        edge_label_background: card_bg,
        cluster_background: tint_color(card_bg, theme.fg, 0.04),
        cluster_border: opaque_over(card_bg, theme.border),
        note_background: tint_color(card_bg, theme.accent, note_tint),
        note_border: tint_color(card_bg, theme.accent, 0.50),
        actor_background: primary_color,
        actor_border: theme.accent,
        activation_background: tint_color(card_bg, theme.accent, 0.22),
        activation_border: theme.accent,
        git_branch_colors: branch_colors,
        git_branch_label_colors: branch_label_colors,
        er_attr_bg_odd: card_bg,
        er_attr_bg_even: primary_color,
        error_color: theme.danger,
        warning_color: theme.accent,
        accent_colors,
        ..MermaidTheme::default()
    }
}

pub(crate) fn is_mermaid_code_block(code_blk: &CodeBlock) -> Option<u32> {
    let trimmed = code_blk.lang.trim_start();
    if !trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("mermaid"))
    {
        return None;
    }
    let scale_pct = parse_mermaid_info(trimmed)?;
    is_supported_diagram_type(&code_blk.code).then_some(scale_pct)
}

pub(crate) fn collect_active_mermaid_keys(
    items: &[ChatBlockItem],
    theme_fp: u64,
    out: &mut HashSet<MermaidDiagramKey>,
) {
    for item in items {
        if let Some(code_blk) = item.as_code()
            && code_blk.fence_closed
            && let Some(scale_pct) = is_mermaid_code_block(code_blk)
        {
            out.insert(MermaidDiagramKey::new(
                SharedString::from(code_blk.code.as_str()),
                scale_pct,
                theme_fp,
            ));
        }
    }
}

impl ChatView {
    pub(crate) fn sync_mermaid_state_on_render(&mut self) {
        let mut ready_item_ids = Vec::new();
        {
            let mermaid = self.render_cache.mermaid.borrow();
            let mut states = self.render_cache.mermaid_states.borrow_mut();
            for (&item_id, state) in states.iter_mut() {
                if let Some(ref key) = state.awaiting_render
                    && mermaid.get(key).is_some_and(|e| !e.is_pending())
                {
                    state.awaiting_render = None;
                    ready_item_ids.push(item_id);
                }
            }
        }
        for item_id in ready_item_ids {
            self.remeasure_item_by_id(item_id);
        }
    }

    pub(crate) fn prune_mermaid_cache_after_list_prepaint(&mut self, cx: &mut Context<Self>) {
        if self.render_cache.pending_mermaid_retain.get()
            && !self.render_cache.mermaid.borrow().has_pending()
        {
            let mut active = HashSet::new();
            collect_active_mermaid_keys(
                &self.model.items,
                self.render_cache.mermaid_theme_fingerprint,
                &mut active,
            );
            self.render_cache.mermaid.borrow_mut().retain(&active, cx);
            self.render_cache.pending_mermaid_retain.set(false);
        }
    }

    pub(crate) fn set_mermaid_showing_code(
        &mut self,
        item_id: u64,
        showing_code: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = {
            let mut states = self.render_cache.mermaid_states.borrow_mut();
            let state = states.entry(item_id).or_default();
            if state.showing_code == showing_code {
                false
            } else {
                state.showing_code = showing_code;
                true
            }
        };
        if changed {
            self.remeasure_item_by_id(item_id);
            cx.notify();
        }
    }

    fn anchor_chat_vertical_zoom(
        &mut self,
        item_ix: usize,
        scroll_handle: &ScrollHandle,
        anchor_window_y: Pixels,
        base_h: f32,
        old_zoom: f32,
        next_zoom: f32,
    ) {
        let vp_bounds = self.list_state.viewport_bounds();
        let scroll_bounds = scroll_handle.bounds();
        if vp_bounds.size.height <= px(1.) || scroll_bounds.size.height <= px(1.) {
            return;
        }
        let Some(row_bounds) = self.row_bounds(item_ix) else {
            return;
        };
        let img_top_in_row = (f32::from(scroll_bounds.top()) + CHAT_MERMAID_PAD_TOP
            - f32::from(row_bounds.top()))
        .max(0.0);
        let img_top_window = if let Some((prev_off_in_row, prev_vp_y)) =
            self.list_state.pending_item_anchor(item_ix)
        {
            f32::from(vp_bounds.top()) + f32::from(prev_vp_y - prev_off_in_row) + img_top_in_row
        } else {
            f32::from(scroll_bounds.top()) + CHAT_MERMAID_PAD_TOP
        };
        let Some(anchored_y) = solve_anchored_y_for_zoom(
            img_top_window,
            f32::from(anchor_window_y),
            base_h,
            old_zoom,
            next_zoom,
        ) else {
            return;
        };
        let target_in_row = px(img_top_in_row + anchored_y.norm_y * anchored_y.new_img_h);
        let viewport_y = anchor_window_y - vp_bounds.top();
        self.list_state
            .set_pending_item_anchor(item_ix, target_in_row, viewport_y);
        self.scroll.suppress_follow_tail_on_overflow = true;
        self.scroll.follow_tail_on_overflow = false;
    }

    fn set_mermaid_zoom_exact(
        &mut self,
        item_id: u64,
        key: &MermaidDiagramKey,
        next_zoom: f32,
        cx: &mut Context<Self>,
    ) {
        let zoom = sanitize_mermaid_zoom(next_zoom);
        let base_size = self
            .render_cache
            .mermaid
            .borrow()
            .get(key)
            .and_then(|e| e.natural_size());
        let item_ix = self.model.items.iter().position(|b| b.id == item_id);

        let transition = {
            let mut states = self.render_cache.mermaid_states.borrow_mut();
            let state = states.entry(item_id).or_default();
            let old_zoom = sanitize_mermaid_zoom(state.zoom);
            if (old_zoom - zoom).abs() < 0.001 {
                None
            } else {
                state.zoom = zoom;
                state.debounce_task = None;
                let scroll_handle = state.scroll.handle.clone();
                let center = (scroll_handle.bounds().size.width > px(1.)
                    && scroll_handle.bounds().size.height > px(1.))
                .then(|| scroll_handle.bounds().center());
                if let (Some(pos), Some(base)) = (center, base_size) {
                    apply_anchored_scroll_x_for_zoom(
                        &scroll_handle,
                        Some(pos.x),
                        f32::from(base.width),
                        CHAT_MERMAID_PAD_X,
                        old_zoom,
                        zoom,
                    );
                }
                Some((old_zoom, zoom, scroll_handle, center))
            }
        };
        if let Some((old_zoom, zoom, scroll_handle, center)) = transition {
            if let (Some(pos), Some(base), Some(ix)) = (center, base_size, item_ix) {
                self.anchor_chat_vertical_zoom(
                    ix,
                    &scroll_handle,
                    pos.y,
                    f32::from(base.height),
                    old_zoom,
                    zoom,
                );
            }
            self.render_cache
                .mermaid
                .borrow_mut()
                .rerasterize(key, zoom, cx);
            self.remeasure_item_by_id(item_id);
            cx.notify();
        }
    }

    fn step_mermaid_zoom_click(
        &mut self,
        item_id: u64,
        key: &MermaidDiagramKey,
        factor: f32,
        cx: &mut Context<Self>,
    ) {
        let next_zoom = {
            let states = self.render_cache.mermaid_states.borrow();
            let current = states.get(&item_id).map_or(1.0, |s| s.zoom);
            step_mermaid_zoom(current, factor, MERMAID_ZOOM_SNAP_CLICK)
        };
        self.set_mermaid_zoom_exact(item_id, key, next_zoom, cx);
    }

    fn apply_mermaid_gesture_zoom(
        &mut self,
        item_id: u64,
        key: MermaidDiagramKey,
        factor: f32,
        anchor_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let base_size = self
            .render_cache
            .mermaid
            .borrow()
            .get(&key)
            .and_then(|e| e.natural_size());
        let item_ix = self.model.items.iter().position(|b| b.id == item_id);

        let transition = {
            let mut states = self.render_cache.mermaid_states.borrow_mut();
            let state = states.entry(item_id).or_default();
            let old_zoom = sanitize_mermaid_zoom(state.zoom);
            let next_zoom = step_mermaid_zoom(old_zoom, factor, MERMAID_ZOOM_SNAP_GESTURE);
            if (old_zoom - next_zoom).abs() < 0.0005 {
                None
            } else {
                state.zoom = next_zoom;
                let scroll_handle = state.scroll.handle.clone();
                if let Some(base) = base_size {
                    apply_anchored_scroll_x_for_zoom(
                        &scroll_handle,
                        anchor_pos.map(|p| p.x),
                        f32::from(base.width),
                        CHAT_MERMAID_PAD_X,
                        old_zoom,
                        next_zoom,
                    );
                }
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(MERMAID_RERASTER_DEBOUNCE)
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if let Some(state) = view
                            .render_cache
                            .mermaid_states
                            .borrow_mut()
                            .get_mut(&item_id)
                        {
                            state.debounce_task = None;
                        }
                        view.render_cache
                            .mermaid
                            .borrow_mut()
                            .rerasterize(&key, next_zoom, cx);
                        view.remeasure_item_by_id(item_id);
                        cx.notify();
                    });
                });
                state.debounce_task = Some(task);
                Some((old_zoom, next_zoom, scroll_handle))
            }
        };
        if let Some((old_zoom, next_zoom, scroll_handle)) = transition {
            if let (Some(pos), Some(base), Some(ix)) = (anchor_pos, base_size, item_ix) {
                self.anchor_chat_vertical_zoom(
                    ix,
                    &scroll_handle,
                    pos.y,
                    f32::from(base.height),
                    old_zoom,
                    next_zoom,
                );
            }
            self.remeasure_item_by_id(item_id);
            cx.notify();
        }
    }

    fn handle_mermaid_pinch(
        &mut self,
        item_id: u64,
        key: MermaidDiagramKey,
        ev: &PinchEvent,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if let Some(factor) = zoom_factor_from_pinch(ev.delta) {
            self.apply_mermaid_gesture_zoom(item_id, key, factor, Some(ev.position), cx);
        }
    }

    fn handle_mermaid_scroll_wheel(
        &mut self,
        item_id: u64,
        key: MermaidDiagramKey,
        ev: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !ev.modifiers.platform && !ev.modifiers.control {
            let stop = {
                let states = self.render_cache.mermaid_states.borrow();
                states.get(&item_id).is_some_and(|s| {
                    s.scroll
                        .should_stop_scroll_propagation(ev, window.line_height())
                })
            };
            if stop {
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
            self.apply_mermaid_gesture_zoom(item_id, key, factor, Some(ev.position), cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_mermaid_block(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        code_blk: &CodeBlock,
        scale_pct: u32,
        resolved_sel: Option<ResolvedSelection>,
        active_caret: Option<crate::selection::ActiveCaret>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let accent = t.accent;
        let hover_bg = t.hover;
        let control_bg = t.control;
        let active_bg = t.surface_elevated;
        let item_id = item.id;

        let theme_fp = self.render_cache.mermaid_theme_fingerprint;
        let (showing_code, zoom, scroll_handle, key, zoom_label, status) = {
            let mut states = self.render_cache.mermaid_states.borrow_mut();
            let state = states.entry(item_id).or_default();
            let showing_code = state.showing_code;
            let zoom = sanitize_mermaid_zoom(state.zoom);
            let scroll_handle = state.scroll.handle.clone();
            let key = state.resolve_key(&code_blk.code, scale_pct, theme_fp);
            let zoom_label = state.zoom_label(zoom);
            let entry = if showing_code {
                self.render_cache.mermaid.borrow().get(&key).cloned()
            } else {
                Some(self.render_cache.mermaid.borrow_mut().get_or_spawn(
                    key.clone(),
                    zoom,
                    Arc::clone(&self.render_cache.mermaid_theme),
                    cx,
                ))
            };
            let status = entry.as_ref().map(|e| e.status());
            if !showing_code && matches!(status, Some(MermaidRenderStatus::Pending { .. })) {
                state.awaiting_render = Some(key.clone());
            } else {
                state.awaiting_render = None;
            }
            (showing_code, zoom, scroll_handle, key, zoom_label, status)
        };

        let code_for_copy = key.contents.clone();

        let header = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_xs().text_color(t.dim).child("MERMAID"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .rounded(px(5.))
                            .bg(control_bg)
                            .p(px(2.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .id(("chat-mermaid-mode-diagram", item_id))
                                    .px(px(7.))
                                    .py(px(1.5))
                                    .rounded(px(3.5))
                                    .cursor(CursorStyle::PointingHand)
                                    .text_xs()
                                    .when(!showing_code, |el| el.bg(active_bg).text_color(t.fg))
                                    .when(showing_code, |el| {
                                        el.text_color(t.muted).hover(move |s| s.bg(hover_bg))
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.set_mermaid_showing_code(item_id, false, cx);
                                    }))
                                    .child("Diagram"),
                            )
                            .child(
                                div()
                                    .id(("chat-mermaid-mode-code", item_id))
                                    .px(px(7.))
                                    .py(px(1.5))
                                    .rounded(px(3.5))
                                    .cursor(CursorStyle::PointingHand)
                                    .text_xs()
                                    .when(showing_code, |el| el.bg(active_bg).text_color(t.fg))
                                    .when(!showing_code, |el| {
                                        el.text_color(t.muted).hover(move |s| s.bg(hover_bg))
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.set_mermaid_showing_code(item_id, true, cx);
                                    }))
                                    .child("Code"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .when(!showing_code, |el| {
                        let key_out = key.clone();
                        let key_reset = key.clone();
                        let key_in = key.clone();
                        el.child(
                            div()
                                .id(("chat-mermaid-zoom-out", item_id))
                                .px(px(5.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor(CursorStyle::PointingHand)
                                .text_xs()
                                .text_color(t.muted)
                                .hover(move |s| s.bg(hover_bg).text_color(accent))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.step_mermaid_zoom_click(
                                        item_id,
                                        &key_out,
                                        1.0 / MERMAID_ZOOM_STEP,
                                        cx,
                                    );
                                }))
                                .child("−"),
                        )
                        .child(
                            div()
                                .id(("chat-mermaid-zoom-reset", item_id))
                                .px(px(5.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor(CursorStyle::PointingHand)
                                .font(aera_ui::monospace_font())
                                .text_xs()
                                .text_color(t.muted)
                                .hover(move |s| s.bg(hover_bg).text_color(accent))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_mermaid_zoom_exact(item_id, &key_reset, 1.0, cx);
                                }))
                                .child(zoom_label),
                        )
                        .child(
                            div()
                                .id(("chat-mermaid-zoom-in", item_id))
                                .px(px(5.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor(CursorStyle::PointingHand)
                                .text_xs()
                                .text_color(t.muted)
                                .hover(move |s| s.bg(hover_bg).text_color(accent))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.step_mermaid_zoom_click(
                                        item_id,
                                        &key_in,
                                        MERMAID_ZOOM_STEP,
                                        cx,
                                    );
                                }))
                                .child("+"),
                        )
                    })
                    .child(
                        div()
                            .id(("copy-mermaid", item_id))
                            .group("copy-mermaid-btn")
                            .p(px(4.))
                            .rounded(px(5.))
                            .hover(move |s| s.bg(hover_bg))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .data(COPY_SVG)
                                    .size(aera_ui::icon_px(13.))
                                    .text_color(t.muted)
                                    .group_hover("copy-mermaid-btn", move |s| s.text_color(accent)),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_clipboard(
                                    gpui::ClipboardKind::Standard,
                                    ClipboardItem::new_string(code_for_copy.to_string()),
                                );
                                this.show_toast("Mermaid copied", cx);
                            })),
                    ),
            );

        let drafts = self.inline_drafts_for_item(item_id, cx);

        let body: AnyElement = if showing_code {
            self.render_mermaid_code_body(idx, item, &drafts, resolved_sel, cx)
        } else {
            match status {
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
                    let key_for_pinch = key.clone();
                    div()
                        .relative()
                        .w_full()
                        .min_w_0()
                        .debug_selector(move || format!("chat-mermaid-viewport-{item_id}"))
                        .child(
                            div()
                                .id(("chat-mermaid-scroll", item_id))
                                .flex()
                                .w_full()
                                .min_w_0()
                                .overflow_x_scroll()
                                .restrict_scroll_to_axis()
                                .track_scroll(&scroll_handle)
                                .on_scroll(cx.listener(
                                    move |this, ev: &ScrollEvent, window, cx| {
                                        this.handle_mermaid_scroll_wheel(
                                            item_id,
                                            key_for_scroll.clone(),
                                            ev,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                                .on_pinch(cx.listener(move |this, ev: &PinchEvent, _, cx| {
                                    this.handle_mermaid_pinch(
                                        item_id,
                                        key_for_pinch.clone(),
                                        ev,
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .flex_none()
                                        .mx_auto()
                                        .pt(px(CHAT_MERMAID_PAD_TOP))
                                        .pb(px(14.))
                                        .px(px(CHAT_MERMAID_PAD_X))
                                        .child(
                                            div()
                                                .flex_none()
                                                .w(px(w))
                                                .h(px(h))
                                                .debug_selector(move || {
                                                    format!("chat-mermaid-img-{item_id}")
                                                })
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
                                ("chat-mermaid-scrollbar", item_id),
                                scroll_handle,
                                t.scrollbar,
                            )
                            .thumb_width(5.0)
                            .inset_bottom(8.0)
                            .inset_horizontal(6.0)
                            .min_thumb(28.0)
                            .always_visible(true),
                        )
                        .into_any_element()
                }
                Some(MermaidRenderStatus::Pending { fallback: None }) | None => div()
                    .w_full()
                    .px(px(6.))
                    .py(px(12.))
                    .text_xs()
                    .text_color(t.muted)
                    .child("Rendering Mermaid diagram…")
                    .into_any_element(),
                Some(MermaidRenderStatus::Failed(err)) => div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(t.danger_bg)
                            .border_1()
                            .border_color(t.danger_border)
                            .text_xs()
                            .text_color(t.danger)
                            .child(format!("Mermaid render error: {err}")),
                    )
                    .child(self.render_mermaid_code_body(idx, item, &drafts, resolved_sel, cx))
                    .into_any_element(),
            }
        };

        let focused_diagram = !showing_code && active_caret.is_some_and(|c| c.item_idx == idx);
        let card = div()
            .id(("chat-mermaid-card", item_id))
            .relative()
            .w_full()
            .min_w_0()
            .rounded(px(10.))
            .bg(t.surface)
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(header)
            .child(body)
            .when(focused_diagram, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(accent),
                )
            });

        if drafts.is_empty() {
            return card.into_any_element();
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(card)
            .children(
                drafts
                    .iter()
                    .map(|draft| self.render_inline_quote_composer(draft, cx)),
            )
            .into_any_element()
    }

    fn render_mermaid_code_body(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        drafts: &[super::RenderableInlineDraft],
        resolved_sel: Option<ResolvedSelection>,
        cx: &gpui::App,
    ) -> AnyElement {
        let super::CachedCodeRender {
            raw,
            highlights: base_hl,
            ..
        } = self.cached_code_render(item);
        let mut quote_ranges: Vec<Range<usize>> =
            drafts.iter().map(|d| d.selected_range.clone()).collect();
        quote_ranges.extend(self.extra_quote_highlights_for_item(item.id, cx));
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, raw.len()));
        let selectable = SelectableText::new(
            item.id,
            idx,
            raw,
            Rc::clone(&self.render_cache.empty_links),
            sel_range,
            self.selection_state.rendered_texts.clone(),
        )
        .with_highlights(base_hl)
        .with_shaped_cache(Rc::clone(&self.render_cache.shaped_texts), 0)
        .with_quote_ranges(quote_ranges)
        .with_search_results(self.active_search_results());

        div()
            .w_full()
            .font(aera_ui::monospace_font())
            .text_size(aera_ui::rem_px(12.5))
            .line_height(aera_ui::rem_px(18.))
            .text_color(self.theme.text)
            .child(selectable)
            .into_any_element()
    }
}

#[cfg(test)]
impl ChatView {
    pub(crate) fn mermaid_state_snapshot_for_test(&self, item_id: u64) -> Option<(bool, f32)> {
        self.render_cache
            .mermaid_states
            .borrow()
            .get(&item_id)
            .map(|s| (s.showing_code, s.zoom))
    }

    pub(crate) fn mermaid_scroll_metrics_for_test(&self, item_id: u64) -> Option<(f32, f32)> {
        self.render_cache
            .mermaid_states
            .borrow()
            .get(&item_id)
            .map(|s| {
                (
                    f32::from(s.scroll.handle.max_offset().x),
                    f32::from(s.scroll.handle.offset().x),
                )
            })
    }

    pub(crate) fn mermaid_status_for_test(&self, item_id: u64) -> Option<MermaidRenderStatus> {
        let item = self.model.items.iter().find(|b| b.id == item_id)?;
        let code_blk = item.as_code()?;
        let scale_pct = is_mermaid_code_block(code_blk)?;
        let key = MermaidDiagramKey::new(
            SharedString::from(code_blk.code.clone()),
            scale_pct,
            self.render_cache.mermaid_theme_fingerprint,
        );
        self.render_cache
            .mermaid
            .borrow()
            .get(&key)
            .map(|e| e.status())
    }

    pub(crate) fn mermaid_cache_has_entry_for_code_for_test(
        &self,
        code: &str,
        scale_pct: u32,
    ) -> bool {
        let key = MermaidDiagramKey::new(
            SharedString::from(code.to_string()),
            scale_pct,
            self.render_cache.mermaid_theme_fingerprint,
        );
        self.render_cache.mermaid.borrow().get(&key).is_some()
    }
}
