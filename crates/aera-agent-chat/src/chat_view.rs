use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::v1::schema::SessionId;
use gpui::{
    Anchor, AnyElement, App, Bounds, Context, CursorStyle, Entity, FocusHandle, Focusable as _,
    FontWeight, Image, ImageFormat, IntoElement, KeyBinding, ListAlignment, ListOffset, ListState,
    MouseButton, Pixels, Point, SharedString, Subscription, Window, WindowControlArea, actions,
    anchored, deferred, div, list, prelude::*, px,
};

use crate::acp_mock;
use crate::chat_selection::SelectionMode;
use crate::model::{AuthorRole, ChatSessionModel, ListOp};
use crate::selection::{ChatSelection, PostListSync, PrepaintReset, RenderedTextBlock};
use crate::text_input::{PromptInput, SubmitPrompt};
use crate::theme_vesper as v;

actions!(chat_view, [CopySelection, ClearSelection, CloseWindow]);

pub fn bind_chat_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-c", CopySelection, Some("ChatView")),
        KeyBinding::new("escape", ClearSelection, Some("ChatView")),
        KeyBinding::new("cmd-w", CloseWindow, None),
    ]);
}

const AGENT_AVATAR_PNG: &[u8] = include_bytes!("../assets/avatar_agent.png");
const USER_AVATAR_PNG: &[u8] = include_bytes!("../assets/avatar_user.png");
const CHEVRON_RIGHT_SVG: &[u8] = include_bytes!("../assets/icon_chevron.svg");
const CHEVRON_DOWN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M3.5 6 L8 10.5 L12.5 6" fill="none" stroke="#7E7E88" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"##;
const CHEVRON_LEFT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M10 3.5 L5.5 8 L10 12.5" fill="none" stroke="#7E7E88" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"##;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StickyAvatarState {
    pub active_turn_id: Option<i32>,
    pub active_role: AuthorRole,
    pub is_sticking: bool,
    pub sticky_y: Pixels,
}

#[derive(Clone, Debug)]
pub(crate) struct ConfigMenuState {
    pub anchor: Point<Pixels>,
    pub active_option_id: Option<String>,
}

pub struct ChatView {
    pub model: ChatSessionModel,
    pub list_state: ListState,
    pub follow_tail: bool,
    pub focus_handle: FocusHandle,
    pub input_state: Entity<PromptInput>,
    pub selection: Option<ChatSelection>,
    pub(crate) selection_mode: SelectionMode,
    pub is_selecting: bool,
    pub drag_pos: Option<Point<Pixels>>,
    pub autoscroll_active: bool,
    pub rendered_texts: Rc<RefCell<Vec<RenderedTextBlock>>>,
    pub rendered_row_bounds: Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>,
    pub(crate) last_render_sticky: StickyAvatarState,
    pub last_render_scrolled_up: bool,
    pub agent_avatar: Arc<Image>,
    pub user_avatar: Arc<Image>,
    pub chevron_right: Arc<Image>,
    pub chevron_down: Arc<Image>,
    pub chevron_left: Arc<Image>,
    pub toast: Option<SharedString>,
    pub toast_seq: u64,
    scrollbar_visible: bool,
    scrollbar_seq: u64,
    pub(crate) config_menu: Option<ConfigMenuState>,
    show_titlebar: bool,
    _subscriptions: Vec<Subscription>,
}

impl ChatView {
    pub fn input_focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.input_state.focus_handle(cx)
    }

    pub fn with_titlebar(mut self, show: bool) -> Self {
        self.show_titlebar = show;
        self
    }

    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut model = ChatSessionModel::default();
        model.load_initial_demo();

        let total_rows = model.items.len() + 1;
        let list_state = ListState::new(total_rows, ListAlignment::Bottom, px(400.)).measure_all();

        let weak = cx.weak_entity();
        list_state.set_scroll_handler(move |ev, _, cx| {
            let _ = weak.update(cx, |this, _| {
                if !ev.is_scrolled || ev.visible_range.end < ev.count {
                    this.follow_tail = !ev.is_scrolled;
                }
            });
        });

        let input_state = cx.new(|cx| PromptInput::new("Ask anything… (Enter to send)", cx));

        let sub_submit = cx.subscribe(&input_state, |this, _, _: &SubmitPrompt, cx| {
            this.submit_input(cx);
        });
        let sub_input = cx.observe(&input_state, |_, _, cx| cx.notify());

        let svg_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()));
        let png_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()));

        Self {
            model,
            list_state,
            follow_tail: true,
            focus_handle: cx.focus_handle(),
            input_state,
            selection: None,
            selection_mode: SelectionMode::Char,
            is_selecting: false,
            drag_pos: None,
            autoscroll_active: false,
            rendered_texts: Rc::new(RefCell::new(Vec::new())),
            rendered_row_bounds: Rc::new(RefCell::new(Vec::new())),
            last_render_sticky: StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::Agent,
                is_sticking: false,
                sticky_y: px(8.),
            },
            last_render_scrolled_up: false,
            agent_avatar: png_img(AGENT_AVATAR_PNG),
            user_avatar: png_img(USER_AVATAR_PNG),
            chevron_right: svg_img(CHEVRON_RIGHT_SVG),
            chevron_down: svg_img(CHEVRON_DOWN_SVG),
            chevron_left: svg_img(CHEVRON_LEFT_SVG),
            toast: None,
            toast_seq: 0,
            scrollbar_visible: false,
            scrollbar_seq: 0,
            config_menu: None,
            show_titlebar: true,
            _subscriptions: vec![sub_submit, sub_input],
        }
    }

    pub fn toggle_config_menu(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        if self.config_menu.is_some() {
            self.config_menu = None;
        } else {
            self.config_menu = Some(ConfigMenuState {
                anchor,
                active_option_id: None,
            });
        }
        cx.notify();
    }

    pub(crate) fn close_config_menu(&mut self, cx: &mut Context<Self>) {
        if self.config_menu.take().is_some() {
            cx.notify();
        }
    }

    fn flash_scrollbar(&mut self, cx: &mut Context<Self>) {
        self.scrollbar_visible = true;
        self.scrollbar_seq = self.scrollbar_seq.wrapping_add(1);
        let seq = self.scrollbar_seq;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.scrollbar_seq == seq {
                    this.scrollbar_visible = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_config_submenu(&mut self, option_id: String, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.config_menu {
            menu.active_option_id = Some(option_id);
            cx.notify();
        }
    }

    fn back_to_config_root(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.config_menu {
            menu.active_option_id = None;
            cx.notify();
        }
    }

    fn select_config_option(&mut self, option_id: &str, value: String, cx: &mut Context<Self>) {
        let _ = self.model.set_config_option(option_id, value);
        self.config_menu = None;
        cx.notify();
    }

    fn render_config_popover(&self, menu: &ConfigMenuState, cx: &mut Context<Self>) -> AnyElement {
        let anchor = menu.anchor;
        let content = if let Some(active_id) = &menu.active_option_id
            && let Some(opt) = self
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == *active_id)
        {
            let opt_id = opt.id.clone();
            let opt_name = opt.name.clone();
            let current_val = opt.current_value.clone();
            let items: Vec<_> = opt
                .options
                .iter()
                .enumerate()
                .map(|(ix, val)| {
                    let is_selected = val.value == current_val;
                    let val_str = val.value.clone();
                    let label = val.name.clone();
                    let opt_id_click = opt_id.clone();

                    div()
                        .id(("cfg-val", ix))
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(if is_selected {
                            v::c(v::FG)
                        } else {
                            v::c(v::TEXT)
                        })
                        .hover(|s| s.bg(v::c(v::HOVER)))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            div()
                                .w(px(14.))
                                .text_size(px(11.5))
                                .text_color(v::c(v::MINT))
                                .child(if is_selected { "✓" } else { "" }),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_config_option(&opt_id_click, val_str.clone(), cx);
                        }))
                })
                .collect();

            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .id("cfg-back-btn")
                        .w_full()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(v::c(v::MUTED))
                        .hover(|s| s.bg(v::c(v::HOVER)).text_color(v::c(v::FG)))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            gpui::img(self.chevron_left.clone())
                                .w(px(12.))
                                .h(px(12.))
                                .flex_shrink_0(),
                        )
                        .child(opt_name)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.back_to_config_root(cx);
                        })),
                )
                .child(div().h(px(1.)).w_full().my(px(2.)).bg(v::c(v::BORDER)))
                .children(items)
        } else {
            let rows: Vec<_> = self
                .model
                .config_options
                .iter()
                .enumerate()
                .map(|(ix, opt)| {
                    let opt_id = opt.id.clone();
                    let row_text = format!("{} — {}", opt.name, opt.current_label());

                    div()
                        .id(("cfg-opt", ix))
                        .w_full()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .text_size(px(12.5))
                        .text_color(v::c(v::FG))
                        .hover(|s| s.bg(v::c(v::HOVER)))
                        .cursor(CursorStyle::PointingHand)
                        .child(div().flex_1().min_w_0().truncate().child(row_text))
                        .child(
                            gpui::img(self.chevron_right.clone())
                                .w(px(12.))
                                .h(px(12.))
                                .flex_shrink_0(),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_config_submenu(opt_id.clone(), cx);
                        }))
                })
                .collect();

            div().flex().flex_col().gap(px(2.)).children(rows)
        };

        div()
            .id("config-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_config_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.close_config_menu(cx)),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("config-menu-popover")
                            .w(px(264.))
                            .p(px(5.))
                            .rounded(px(10.))
                            .bg(v::c(v::SURFACE))
                            .border_1()
                            .border_color(v::c(0x303030))
                            .shadow_md()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(content),
                    ),
            ))
            .into_any_element()
    }

    pub fn sync_after_list_prepaint(&mut self, cx: &mut Context<Self>) {
        let sticky = self.compute_sticky_avatar();
        let scrolled_up = !self.is_at_bottom();
        self.follow_tail = !scrolled_up;

        if sticky != self.last_render_sticky || scrolled_up != self.last_render_scrolled_up {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }
    }

    pub fn apply_ops(&self, ops: Vec<ListOp>) {
        for op in ops {
            match op {
                ListOp::Splice { range, count } => self.list_state.splice(range, count),
                ListOp::Remeasure(range) => {
                    let count = range.len();
                    self.list_state.splice(range, count);
                }
                ListOp::Reset(count) => self.list_state.reset(count + 1),
            }
        }
    }

    pub fn current_scroll_y(&self) -> Pixels {
        let count = self.model.items.len() + 1;
        let max_y = self.list_state.max_offset_for_scrollbar().y;
        if self.list_state.logical_scroll_top().item_ix >= count {
            max_y
        } else {
            (-self.list_state.scroll_px_offset_for_scrollbar().y).clamp(px(0.), max_y)
        }
    }

    pub fn is_at_bottom(&self) -> bool {
        let count = self.model.items.len() + 1;
        if self.list_state.logical_scroll_top().item_ix >= count {
            return true;
        }
        let max_y = self.list_state.max_offset_for_scrollbar().y;
        let cur_y = (-self.list_state.scroll_px_offset_for_scrollbar().y).clamp(px(0.), max_y);
        max_y <= px(2.) || (max_y - cur_y) <= px(16.)
    }

    pub fn scroll_to_end(&mut self) {
        self.follow_tail = true;
        let total = self.model.items.len() + 1;
        if self.list_state.viewport_bounds().size.height > px(1.) {
            // For `ListAlignment::Bottom`, setting scrollbar offset to bottom clears
            // `logical_scroll_top` (`None`), enabling native single-frame tail following.
            self.list_state
                .set_offset_from_scrollbar(Point::new(px(0.), px(-1_000_000.)));
        } else {
            self.list_state.scroll_to(ListOffset {
                item_ix: total,
                offset_in_item: px(0.),
            });
        }
    }

    pub fn show_toast(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast = Some(msg.into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.toast_seq == seq {
                    view.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle_expanded(&mut self, idx: usize, cx: &mut Context<Self>) {
        let was_at_bottom = self.follow_tail || self.is_at_bottom();
        let ops = self.model.toggle_expanded(idx);
        self.apply_ops(ops);
        if was_at_bottom {
            self.scroll_to_end();
        }
        cx.notify();
    }

    pub fn append_stress_history(&mut self, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        let ops = self.model.append_stress_history();
        self.apply_ops(ops);
        self.scroll_to_end();
        cx.notify();
    }

    pub fn append_stress_tools(&mut self, tool_count: usize, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        let ops = self.model.append_stress_tools(tool_count);
        self.apply_ops(ops);
        self.scroll_to_end();
        cx.notify();
    }

    pub fn reset_demo(&mut self, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        let op = self.model.reset_demo();
        self.apply_ops(vec![op]);
        self.scroll_to_end();
        cx.notify();
    }

    pub fn submit_input(&mut self, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        let raw = self.input_state.read(cx).value().to_string();
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            return;
        }

        self.input_state.update(cx, |state, cx| {
            state.set_value("", cx);
        });

        let (seq, ops) = self.model.begin_user_and_agent_turn(&trimmed);
        self.apply_ops(ops);
        self.scroll_to_end();
        cx.notify();

        let sid = self.model.session_id.clone();
        self.spawn_stream_task(sid, trimmed, seq, cx);
    }

    fn spawn_stream_task(
        &mut self,
        sid: SessionId,
        prompt: String,
        turn_seq: u32,
        cx: &mut Context<Self>,
    ) {
        let steps = acp_mock::mock_stream_steps(sid, prompt, turn_seq);
        cx.spawn(async move |this, cx| {
            for (delay, notif) in steps {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |view, cx| {
                    let ops = view.model.apply_acp_notification(notif);
                    view.apply_ops(ops);
                    if view.follow_tail {
                        view.scroll_to_end();
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn row_bounds(&self, ix: usize) -> Option<Bounds<Pixels>> {
        self.list_state.bounds_for_item(ix).or_else(|| {
            self.rendered_row_bounds
                .borrow()
                .iter()
                .find(|(row_ix, _)| *row_ix == ix)
                .map(|(_, bounds)| *bounds)
        })
    }

    pub(crate) fn compute_sticky_avatar(&self) -> StickyAvatarState {
        let item_count = self.model.items.len();
        let list_count = item_count + 1;
        let sticky_top = px(8.);
        let avatar_size = px(42.);
        let push_gap = px(10.);

        if item_count == 0 {
            return StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::Agent,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let vp = self.list_state.viewport_bounds();
        let top = self.list_state.logical_scroll_top();
        let active_ix = if top.item_ix >= list_count {
            // In `ListAlignment::Bottom` pinned mode (`logical_scroll_top == None`),
            // `bounds_for_item` returns `None`; read the prepainted row bounds instead.
            let mut best_le: Option<(usize, Bounds<Pixels>)> = None;
            let mut min_row: Option<(usize, Bounds<Pixels>)> = None;
            for &(ix, b) in self.rendered_row_bounds.borrow().iter() {
                if min_row.is_none_or(|(min_ix, _)| ix < min_ix) {
                    min_row = Some((ix, b));
                }
                if b.origin.y - vp.origin.y <= sticky_top
                    && best_le.is_none_or(|(best_ix, _)| ix > best_ix)
                {
                    best_le = Some((ix, b));
                }
            }
            match best_le.or(min_row) {
                Some((ix, _)) => ix,
                None => return self.last_render_sticky.clone(),
            }
        } else {
            // Advance active_ix to the item actually crossing `y = sticky_top`, so a turn
            // hands off cleanly to the next turn at `y == sticky_top` with zero jump.
            let mut ix = top.item_ix;
            while ix + 1 < list_count {
                if let Some(next_b) = self.row_bounds(ix + 1) {
                    if next_b.origin.y - vp.origin.y <= sticky_top {
                        ix += 1;
                        continue;
                    }
                }
                break;
            }
            ix
        };

        if active_ix >= item_count {
            return StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::User,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let active_item = &self.model.items[active_ix];
        let turn_id = active_item.turn_id;
        let role = active_item.author.clone();

        let is_sticking = if let Some(first_ix) = self.model.turn_first_index(turn_id) {
            if first_ix < active_ix {
                true
            } else if let Some(b) = self.row_bounds(first_ix) {
                let extra_top = if first_ix == 0 { px(14.) } else { px(0.) };
                (b.origin.y - vp.origin.y) + extra_top < sticky_top
            } else {
                false
            }
        } else {
            false
        };

        if !is_sticking {
            return StickyAvatarState {
                active_turn_id: Some(turn_id),
                active_role: role,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let mut sticky_y = sticky_top;
        // Include the bottom composer row (`item_count`) so the last turn's sticky avatar
        // gets pushed upward cleanly when the composer avatar approaches from below.
        let next_ix = self
            .model
            .next_turn_start_index(turn_id)
            .unwrap_or(item_count);
        if let Some(next_bounds) = self.row_bounds(next_ix) {
            let next_rel_y = next_bounds.origin.y - vp.origin.y;
            sticky_y = sticky_top.min(next_rel_y - avatar_size - push_gap);
        }

        StickyAvatarState {
            active_turn_id: Some(turn_id),
            active_role: role,
            is_sticking: true,
            sticky_y,
        }
    }

    fn render_titlebar(
        &self,
        block_count: usize,
        is_streaming: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .h(px(40.))
            .pl(px(78.))
            .pr(px(14.))
            .bg(v::c(v::BG))
            .border_b_1()
            .border_color(v::c(v::BORDER))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |ev, window, _| {
                if ev.click_count == 2 {
                    window.zoom_window();
                }
            })
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .bg(v::c(v::SURFACE))
                    .border_1()
                    .border_color(v::c(v::BORDER))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(v::c(v::FG))
                            .child("📁 aera-rust-gpui"),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(v::c(v::BORDER)))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(v::c(v::MUTED))
                            .child("⑂ main"),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(v::c(v::BORDER)))
                    .child(
                        div()
                            .h(px(20.))
                            .px(px(8.))
                            .rounded_full()
                            .bg(v::c(0x241D17))
                            .border_1()
                            .border_color(v::c(0x3A2D22))
                            .flex()
                            .items_center()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(v::c(v::PEACH))
                            .child("ACP Mock v1"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("add-turns-btn")
                            .h(px(26.))
                            .px(px(10.))
                            .rounded_full()
                            .bg(v::c(v::CONTROL))
                            .border_1()
                            .border_color(v::c(v::BORDER))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(if is_streaming {
                                v::c(v::DIM)
                            } else {
                                v::c(v::MUTED)
                            })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(|s| s.bg(v::c(v::HOVER)))
                            })
                            .child(format!("+3 turns ({block_count} blocks)"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.append_stress_history(cx);
                            })),
                    )
                    .child(
                        div()
                            .id("add-1k-tools-btn")
                            .h(px(26.))
                            .px(px(10.))
                            .rounded_full()
                            .bg(v::c(v::CONTROL))
                            .border_1()
                            .border_color(v::c(v::BORDER))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(if is_streaming {
                                v::c(v::DIM)
                            } else {
                                v::c(v::MUTED)
                            })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(|s| s.bg(v::c(v::HOVER)))
                            })
                            .child("+1k tools")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.append_stress_tools(1000, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("reset-btn")
                            .w(px(26.))
                            .h(px(26.))
                            .rounded_full()
                            .bg(v::c(v::CONTROL))
                            .border_1()
                            .border_color(v::c(v::BORDER))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(13.))
                            .text_color(if is_streaming {
                                v::c(v::DIM)
                            } else {
                                v::c(v::MUTED)
                            })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(|s| s.bg(v::c(v::HOVER)))
                            })
                            .child("↺")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reset_demo(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_subheader(&self, is_streaming: bool, status_text: SharedString) -> AnyElement {
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .h(px(36.))
            .px(px(18.))
            .bg(v::c(v::BG))
            .border_b_1()
            .border_color(v::c(0x1B1B1B))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(16.))
                            .text_color(v::c(v::DIM))
                            .child("‹"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(v::c(v::FG))
                            .child("Agent Client Protocol"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(v::c(v::MUTED))
                            .child("Rust SDK v5 · GPUI · Vesper"),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .rounded_full()
                            .bg(if is_streaming {
                                v::c(v::PEACH)
                            } else {
                                v::c(v::MINT)
                            }),
                    )
                    .child(
                        div()
                            .id("status-label")
                            .text_size(px(12.))
                            .text_color(v::c(v::MUTED))
                            .child(status_text),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ChatView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let block_count = self.model.items.len();
        let is_streaming = self.model.is_streaming;
        let status_text = SharedString::from(self.model.status_text.clone());
        let sticky = self.compute_sticky_avatar();
        let scrolled_up = !self.is_at_bottom();
        let resolved_sel = self
            .selection
            .and_then(|sel| sel.resolve(&self.model.items));
        self.last_render_sticky = sticky.clone();
        self.last_render_scrolled_up = scrolled_up;

        let entity = cx.entity().clone();
        let sticky_for_list = sticky.clone();
        let chat_list = list(self.list_state.clone(), move |idx, _window, cx| {
            entity.update(cx, |this, cx| {
                if idx == this.model.items.len() {
                    this.render_composer_row(cx)
                } else if let Some(item) = this.model.items.get(idx).cloned() {
                    this.render_row(idx, &item, &sticky_for_list, resolved_sel, cx)
                } else {
                    div().into_any_element()
                }
            })
        })
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden();

        let sticky_avatar_el = if sticky.is_sticking {
            Some(
                div()
                    .absolute()
                    .left(px(18.))
                    .top(sticky.sticky_y)
                    .child(self.render_avatar(&sticky.active_role)),
            )
        } else {
            None
        };

        div()
            .on_action(|_: &CloseWindow, window, _| {
                window.remove_window();
            })
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(v::c(v::BG))
            .text_color(v::c(v::TEXT))
            .when(self.show_titlebar, |d| {
                d.child(self.render_titlebar(block_count, is_streaming, cx))
                    .child(self.render_subheader(is_streaming, status_text))
            })
            .child(
                div()
                    .id("chat-viewport")
                    .key_context("ChatView")
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(Self::copy_selection))
                    .on_action(cx.listener(Self::clear_selection))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_chat_mouse_down))
                    .on_scroll(cx.listener(|this, _, _, cx| this.flash_scrollbar(cx)))
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child({
                        let weak_move = cx.weak_entity();
                        let weak_up = cx.weak_entity();
                        PrepaintReset::new(
                            self.rendered_texts.clone(),
                            self.rendered_row_bounds.clone(),
                            move |ev, _, cx| {
                                let _ = weak_move
                                    .update(cx, |this, cx| this.handle_global_mouse_move(ev, cx));
                            },
                            move |_, _, cx| {
                                let _ =
                                    weak_up.update(cx, |this, cx| this.handle_global_mouse_up(cx));
                            },
                        )
                    })
                    .child(chat_list)
                    .child({
                        let weak_sync = cx.weak_entity();
                        PostListSync::new(
                            self.list_state.clone(),
                            self.scrollbar_visible,
                            move |_, cx| {
                                let _ = weak_sync
                                    .update(cx, |this, cx| this.sync_after_list_prepaint(cx));
                            },
                        )
                    })
                    .when_some(sticky_avatar_el, |d, avatar| d.child(avatar))
                    .when_some(self.toast.clone(), |d, msg| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(10.))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .px(px(12.))
                                        .py(px(5.))
                                        .rounded_full()
                                        .bg(v::c(v::HOVER))
                                        .border_1()
                                        .border_color(v::c(v::BORDER))
                                        .text_xs()
                                        .text_color(v::c(v::FG))
                                        .child(msg),
                                ),
                        )
                    })
                    .when(scrolled_up, |d| {
                        d.child(
                            div()
                                .id("scroll-to-bottom")
                                .absolute()
                                .right(px(22.))
                                .bottom(px(16.))
                                .w(px(34.))
                                .h(px(34.))
                                .rounded_full()
                                .bg(v::c(v::CONTROL))
                                .border_1()
                                .border_color(v::c(v::BORDER))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(v::c(v::HOVER)))
                                .text_size(px(15.))
                                .text_color(v::c(v::FG))
                                .child("↓")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.scroll_to_end();
                                    cx.notify();
                                })),
                        )
                    })
                    .when_some(self.config_menu.as_ref(), |d, menu| {
                        d.child(self.render_config_popover(menu, cx))
                    }),
            )
    }
}
