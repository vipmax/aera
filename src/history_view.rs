//! History panel UI: topological Git graph, commit rows, details popover, and context menu.

use std::rc::Rc;
use std::sync::Arc;

use aera_multibuffer::{MultiBuffer, MultiBufferView};
use aera_ui::TextInput;
use gpui::{
    Anchor, AnyElement, AnyView, App, AppContext as _, BorderStyle, Bounds, Context, Corners,
    CursorStyle, Edges, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, PathBuilder, Pixels, Point, Render, Rgba, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled, Window, anchored, canvas, deferred, div,
    point, prelude::FluentBuilder as _, px, quad, rgb, size, transparent_black,
};

use crate::git::GitChangedFile;
use crate::history::{
    CommitFileChange, GRAPH_PALETTE_SIZE, GitCommit, GitRef, GitRefType, GraphLayout,
    format_popover_date, format_relative_date, now_unix_seconds,
};
use crate::icons::{Icon, render_icon};
use crate::theme::Theme;

pub const HISTORY_ROW_HEIGHT: f32 = 44.0;
const GRAPH_LANE_WIDTH: f32 = 14.0;
const GRAPH_INITIAL_MARGIN: f32 = 14.0;
const GRAPH_LINE_WIDTH: f32 = 1.75;

const GRAPH_PALETTE: [u32; GRAPH_PALETTE_SIZE] = [
    0x3B82F6, // Blue (mainline)
    0xF5A623, // Amber / Yellow
    0x1FBAD4, // Cyan / Teal
    0xED4799, // Pink / Magenta
    0x9C59F2, // Purple
    0x33C759, // Green
    0xFA732E, // Orange
    0xF2405E, // Rose
];

/// State for the commit diff currently displayed in the Editor panel.
#[derive(Debug)]
pub struct CommitDiffState {
    pub commit: GitCommit,
    pub files: Vec<GitChangedFile>,
    pub multi_buffer: MultiBuffer,
    pub view: Entity<MultiBufferView>,
    pub additions: usize,
    pub deletions: usize,
}

/// State for the floating commit details popover (`(i)` button or context menu).
#[derive(Debug)]
pub struct CommitDetailPopoverState {
    pub commit: GitCommit,
    pub anchor: Point<Pixels>,
    pub files: Vec<CommitFileChange>,
    pub is_loading_files: bool,
    pub copied_hash: bool,
    pub copied_message: bool,
    pub scroll_handle: ScrollHandle,
}

/// State for the right-click commit context menu.
#[derive(Debug)]
pub struct CommitContextMenuState {
    pub commit: GitCommit,
    pub position: Point<Pixels>,
}

/// State owned by `AeraApp` for the History panel.
#[derive(Debug)]
pub struct HistoryState {
    pub commits: Arc<[GitCommit]>,
    pub graph_layout: Arc<GraphLayout>,
    pub is_loading: bool,
    pub is_loading_more: bool,
    pub has_more: bool,
    pub graph_visible: bool,
    pub search_open: bool,
    pub search_input: Entity<TextInput>,
    pub search_task: Option<gpui::Task<()>>,
    pub load_generation: u64,
    pub popover: Option<CommitDetailPopoverState>,
    pub context_menu: Option<CommitContextMenuState>,
}

impl HistoryState {
    pub fn new(search_input: Entity<TextInput>) -> Self {
        Self {
            commits: Arc::from([]),
            graph_layout: Arc::new(GraphLayout::default()),
            is_loading: false,
            is_loading_more: false,
            has_more: true,
            graph_visible: true,
            search_open: false,
            search_input,
            search_task: None,
            load_generation: 0,
            popover: None,
            context_menu: None,
        }
    }

    pub fn reset(&mut self) {
        self.commits = Arc::from([]);
        self.graph_layout = Arc::new(GraphLayout::default());
        self.is_loading = false;
        self.is_loading_more = false;
        self.has_more = true;
        self.search_task = None;
        self.popover = None;
        self.context_menu = None;
        self.load_generation = self.load_generation.wrapping_add(1);
    }
}

/// Small tooltip view matching the rest of the workspace.
#[derive(Debug)]
pub struct HistoryTooltip {
    text: SharedString,
    theme: &'static Theme,
}

impl HistoryTooltip {
    #[expect(
        clippy::new_ret_no_self,
        reason = "GPUI tooltip closures expect an AnyView directly"
    )]
    pub fn new(text: impl Into<SharedString>, theme: &'static Theme, cx: &mut App) -> AnyView {
        let text = text.into();
        cx.new(|_| Self { text, theme }).into()
    }
}

impl Render for HistoryTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(5.0))
            .bg(theme.card_bg())
            .border_1()
            .border_color(theme.card_border())
            .text_xs()
            .text_color(theme.foreground)
            .child(self.text.clone())
    }
}

fn graph_x_position(lane: u16) -> f32 {
    GRAPH_INITIAL_MARGIN + f32::from(lane) * GRAPH_LANE_WIDTH
}

fn graph_preferred_width(total_lanes: u16) -> f32 {
    let max_lane = total_lanes.saturating_sub(1);
    graph_x_position(max_lane) + 8.0
}

fn graph_color(index: u8) -> Rgba {
    rgb(GRAPH_PALETTE[usize::from(index) % GRAPH_PALETTE.len()])
}

const fn diff_add_color(theme: &Theme) -> Rgba {
    theme.diff_added_gutter
}

const fn diff_del_color(theme: &Theme) -> Rgba {
    theme.diff_deleted_gutter
}

fn paint_vertical_line(
    origin: Point<Pixels>,
    x: f32,
    y_top: f32,
    y_bottom: f32,
    color: Rgba,
    window: &mut Window,
) {
    let half = GRAPH_LINE_WIDTH * 0.5;
    window.paint_quad(quad(
        Bounds::new(
            point(origin.x + px(x - half), origin.y + px(y_top)),
            size(px(GRAPH_LINE_WIDTH), px((y_bottom - y_top).max(0.0))),
        ),
        Corners::default(),
        color,
        Edges::default(),
        transparent_black(),
        BorderStyle::default(),
    ));
}

fn paint_circle_fill(center: Point<Pixels>, radius: f32, color: Rgba, window: &mut Window) {
    let r = px(radius);
    let d = px(radius * 2.0);
    window.paint_quad(quad(
        Bounds::new(point(center.x - r, center.y - r), size(d, d)),
        Corners::all(r),
        color,
        Edges::default(),
        transparent_black(),
        BorderStyle::default(),
    ));
}

fn paint_circle_stroke(
    center: Point<Pixels>,
    radius: f32,
    stroke_width: f32,
    color: Rgba,
    window: &mut Window,
) {
    let r = px(radius);
    let d = px(radius * 2.0);
    window.paint_quad(quad(
        Bounds::new(point(center.x - r, center.y - r), size(d, d)),
        Corners::all(r),
        transparent_black(),
        Edges::all(px(stroke_width)),
        color,
        BorderStyle::default(),
    ));
}

fn paint_dashed_circle(
    center: Point<Pixels>,
    radius: f32,
    stroke_width: f32,
    color: Rgba,
    window: &mut Window,
) {
    let r = px(radius);
    let mut builder = PathBuilder::stroke(px(stroke_width)).dash_array(&[px(2.5), px(2.5)]);
    builder.move_to(point(center.x + r, center.y));
    builder.arc_to(
        point(r, r),
        px(0.0),
        false,
        true,
        point(center.x - r, center.y),
    );
    builder.arc_to(
        point(r, r),
        px(0.0),
        false,
        true,
        point(center.x + r, center.y),
    );
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub fn render_graph_track(layout: Arc<GraphLayout>, row_idx: usize, panel_bg: Rgba) -> AnyElement {
    let Some(&row) = layout.rows.get(row_idx) else {
        return div().flex_shrink_0().into_any_element();
    };
    let width = graph_preferred_width(row.total_lanes);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let height = f32::from(bounds.size.height);
            let mid_y = height / 2.0;

            // 1. Pass-through tracks (straight vertical lines via quad, no path tessellation)
            for track in layout.pass_through_tracks(&row) {
                let x = graph_x_position(track.lane);
                let color = graph_color(track.color_index);
                paint_vertical_line(origin, x, -1.0, height + 1.0, color, window);
            }

            // 2. Inbound segments (top -> mid_y)
            for seg in layout.inbound_segments(&row) {
                let from_x = graph_x_position(seg.from_lane);
                let color = graph_color(seg.color_index);
                if seg.from_lane == seg.to_lane && !seg.is_dashed {
                    paint_vertical_line(origin, from_x, -1.0, mid_y, color, window);
                    continue;
                }

                let to_x = graph_x_position(seg.to_lane);
                let mut builder = PathBuilder::stroke(px(GRAPH_LINE_WIDTH));
                if seg.is_dashed {
                    builder = builder.dash_array(&[px(3.0), px(3.0)]);
                }
                builder.move_to(point(origin.x + px(from_x), origin.y - px(1.0)));
                if seg.from_lane == seg.to_lane {
                    builder.line_to(point(origin.x + px(to_x), origin.y + px(mid_y)));
                } else {
                    let cp1 = point(origin.x + px(from_x), origin.y + px(mid_y * 0.55));
                    let cp2 = point(origin.x + px(to_x), origin.y + px(mid_y * 0.55));
                    builder.cubic_bezier_to(
                        point(origin.x + px(to_x), origin.y + px(mid_y)),
                        cp1,
                        cp2,
                    );
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            }

            // 3. Outbound segments (mid_y -> bottom)
            for seg in layout.outbound_segments(&row) {
                let from_x = graph_x_position(seg.from_lane);
                let color = graph_color(seg.color_index);
                if seg.from_lane == seg.to_lane && !seg.is_dashed {
                    paint_vertical_line(origin, from_x, mid_y, height + 1.0, color, window);
                    continue;
                }

                let to_x = graph_x_position(seg.to_lane);
                let mut builder = PathBuilder::stroke(px(GRAPH_LINE_WIDTH));
                if seg.is_dashed {
                    builder = builder.dash_array(&[px(3.0), px(3.0)]);
                }
                builder.move_to(point(origin.x + px(from_x), origin.y + px(mid_y)));
                if seg.from_lane == seg.to_lane {
                    builder.line_to(point(origin.x + px(to_x), origin.y + px(height + 1.0)));
                } else {
                    let span = height - mid_y;
                    let cp1 = point(origin.x + px(from_x), origin.y + px(mid_y + span * 0.55));
                    let cp2 = point(origin.x + px(to_x), origin.y + px(height - span * 0.45));
                    builder.cubic_bezier_to(
                        point(origin.x + px(to_x), origin.y + px(height + 1.0)),
                        cp1,
                        cp2,
                    );
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            }

            // 4. Commit node
            let node_center = point(
                origin.x + px(graph_x_position(row.node_lane)),
                origin.y + px(mid_y),
            );
            let node_color = graph_color(row.node_color_index);

            if row.is_working_changes {
                paint_dashed_circle(node_center, 5.0, 1.5, node_color, window);
                paint_circle_fill(node_center, 1.8, node_color, window);
            } else if row.is_merge_commit {
                paint_circle_fill(node_center, 5.0, panel_bg, window);
                paint_circle_stroke(node_center, 5.0, 1.5, node_color, window);
                paint_circle_fill(node_center, 2.0, node_color, window);
            } else {
                paint_circle_fill(node_center, 3.5, node_color, window);
                paint_circle_stroke(node_center, 3.5, 0.75, panel_bg.alpha(0.7), window);
            }
        },
    )
    .w(px(width))
    .h(aera_ui::rem_px(HISTORY_ROW_HEIGHT))
    .flex_shrink_0()
    .into_any_element()
}

fn render_ref_badge(git_ref: &GitRef, theme: &Theme) -> AnyElement {
    let is_head = git_ref.ref_type == GitRefType::Head;
    let bg = if is_head {
        theme.accent.alpha(0.20)
    } else {
        theme.foreground.alpha(0.12)
    };
    let tint = if is_head {
        theme.accent
    } else {
        theme.foreground.alpha(0.65)
    };
    let icon = if git_ref.ref_type.is_tag() {
        Icon::Tag
    } else {
        Icon::GitBranch
    };

    div()
        .h(px(15.0))
        .px(px(4.0))
        .rounded(px(3.0))
        .bg(bg)
        .flex()
        .items_center()
        .gap(px(2.5))
        .flex_shrink_0()
        .child(render_icon(icon, 9.0, tint))
        .child(
            div()
                .max_w(px(88.0))
                .text_size(aera_ui::rem_px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tint)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(git_ref.short_name.clone()),
        )
        .into_any_element()
}

/// Callback actions emitted by history rows so `history_view` stays decoupled from `AeraApp`.
pub struct HistoryRowCallbacks {
    pub on_select_working_changes: Box<dyn Fn(&mut Window, &mut App)>,
    pub on_select_commit: Box<dyn Fn(u32, &mut Window, &mut App)>,
    pub on_show_details: Box<dyn Fn(u32, Point<Pixels>, &mut Window, &mut App)>,
    pub on_context_menu: Box<dyn Fn(u32, Point<Pixels>, &mut Window, &mut App)>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "row rendering takes precomputed visual state and callbacks"
)]
pub fn render_history_row(
    row_idx: usize,
    layout: &Arc<GraphLayout>,
    is_selected: bool,
    working_changes_count: usize,
    graph_visible: bool,
    now_secs: i64,
    theme: &'static Theme,
    callbacks: &Rc<HistoryRowCallbacks>,
) -> AnyElement {
    let Some(&row) = layout.rows.get(row_idx) else {
        return div()
            .h(aera_ui::rem_px(HISTORY_ROW_HEIGHT))
            .w_full()
            .into_any_element();
    };
    let selection_bg = theme.accent.alpha(0.18);
    let hover_bg = if is_selected {
        selection_bg
    } else {
        theme.foreground.alpha(0.05)
    };
    let pill_bg = if is_selected {
        selection_bg
    } else {
        theme.panel_bg().alpha(0.0)
    };

    let group_name: SharedString = format!("history-row-{row_idx}").into();
    let meta_color = theme.foreground.alpha(0.55);
    let dot_color = theme.foreground.alpha(0.35);

    let graph_element = if graph_visible {
        render_graph_track(Arc::clone(layout), row_idx, theme.panel_bg())
    } else {
        div().w(px(10.0)).flex_shrink_0().into_any_element()
    };

    let commit_opt = layout.commit_for_row(&row);
    let has_commit = commit_opt.is_some();

    let content_column = if row.is_working_changes {
        let count_label = if working_changes_count > 0 {
            working_changes_count.to_string()
        } else {
            "Clean".to_string()
        };
        let count_tooltip: SharedString = match working_changes_count {
            0 => "Working tree clean".into(),
            1 => "1 file changed".into(),
            _ => format!("{working_changes_count} files changed").into(),
        };

        div()
            .flex_1()
            .min_w_0()
            .pr(px(8.0))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.0))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(render_icon(Icon::Pencil, 12.0, rgb(0xFFA633)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child("Working Changes"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.0))
                            .text_color(theme.foreground.alpha(0.60))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child("Uncommitted local changes"),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(9.0))
                            .text_color(dot_color)
                            .flex_shrink_0()
                            .child("•"),
                    )
                    .child(
                        div()
                            .id(("history-wc-count", row_idx))
                            .text_size(aera_ui::rem_px(10.0))
                            .text_color(theme.foreground.alpha(0.60))
                            .flex_shrink_0()
                            .tooltip(move |_, cx| {
                                HistoryTooltip::new(count_tooltip.clone(), theme, cx)
                            })
                            .child(count_label),
                    ),
            )
            .into_any_element()
    } else if let Some(commit) = commit_opt {
        let rel_time = format_relative_date(commit.timestamp, &commit.formatted_date, now_secs);
        let full_date_tip: SharedString = commit.formatted_date.clone().into();
        let author = if commit.author_name.is_empty() {
            "unknown".to_string()
        } else {
            commit.author_name.clone()
        };
        let files_changed = commit.files_changed;
        let files_tooltip: SharedString = if files_changed == 1 {
            "1 file changed".into()
        } else {
            format!("{files_changed} files changed").into()
        };
        let additions = commit.additions;
        let deletions = commit.deletions;
        let add_color = diff_add_color(theme);
        let del_color = diff_del_color(theme);
        let cb_info = Rc::clone(callbacks);
        let commit_idx = row.commit_idx;

        div()
            .flex_1()
            .min_w_0()
            .pr(px(8.0))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.0))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .when(!commit.refs.is_empty(), |top| {
                        top.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .flex_shrink_0()
                                .children(
                                    commit
                                        .refs
                                        .iter()
                                        .take(2)
                                        .map(|r| render_ref_badge(r, theme)),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(commit.summary.clone()),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .font(aera_ui::monospace_font())
                            .text_size(aera_ui::rem_px(10.0))
                            .text_color(meta_color)
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .child(commit.short_hash.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(10.0))
                            .text_color(meta_color)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(author),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(9.0))
                            .text_color(dot_color)
                            .flex_shrink_0()
                            .child("•"),
                    )
                    .child(
                        div()
                            .id(("history-time", row_idx))
                            .text_size(aera_ui::rem_px(10.0))
                            .text_color(meta_color)
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .when(!full_date_tip.is_empty(), |el| {
                                let tip = full_date_tip.clone();
                                el.tooltip(move |_, cx| HistoryTooltip::new(tip.clone(), theme, cx))
                            })
                            .child(rel_time),
                    )
                    .when(files_changed > 0, |bottom| {
                        bottom
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(9.0))
                                    .text_color(dot_color)
                                    .flex_shrink_0()
                                    .child("•"),
                            )
                            .child(
                                div()
                                    .id(("history-files-count", row_idx))
                                    .text_size(aera_ui::rem_px(10.0))
                                    .text_color(meta_color)
                                    .flex_shrink_0()
                                    .tooltip(move |_, cx| {
                                        HistoryTooltip::new(files_tooltip.clone(), theme, cx)
                                    })
                                    .child(files_changed.to_string()),
                            )
                    })
                    .when(additions > 0, |bottom| {
                        bottom.child(
                            div()
                                .font(aera_ui::monospace_font())
                                .text_size(aera_ui::rem_px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(add_color)
                                .flex_shrink_0()
                                .child(format!("+{additions}")),
                        )
                    })
                    .when(deletions > 0, |bottom| {
                        bottom.child(
                            div()
                                .font(aera_ui::monospace_font())
                                .text_size(aera_ui::rem_px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(del_color)
                                .flex_shrink_0()
                                .child(format!("-{deletions}")),
                        )
                    })
                    .child(
                        div()
                            .id(("history-info-btn", row_idx))
                            .w(px(15.0))
                            .h(px(15.0))
                            .rounded(px(4.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .tooltip(move |_, cx| {
                                HistoryTooltip::new("View commit details", theme, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |ev, window, cx| {
                                cx.stop_propagation();
                                let anchor =
                                    point(ev.position().x - px(6.0), ev.position().y + px(12.0));
                                (cb_info.on_show_details)(commit_idx, anchor, window, cx);
                            })
                            .child(render_icon(Icon::Info, 12.0, theme.foreground.alpha(0.45))),
                    ),
            )
            .into_any_element()
    } else {
        div().flex_1().into_any_element()
    };

    let cb_left = Rc::clone(callbacks);
    let cb_right = Rc::clone(callbacks);
    let is_wc = row.is_working_changes;
    let commit_idx = row.commit_idx;

    div()
        .id(("history-row", row_idx))
        .group(group_name.clone())
        .relative()
        .h(aera_ui::rem_px(HISTORY_ROW_HEIGHT))
        .w_full()
        .cursor(CursorStyle::PointingHand)
        .child(
            div()
                .absolute()
                .left(px(6.0))
                .right(px(6.0))
                .top(px(2.0))
                .bottom(px(2.0))
                .rounded(px(6.0))
                .bg(pill_bg)
                .group_hover(group_name, move |s| s.bg(hover_bg)),
        )
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .when(graph_visible, |el| el.gap(px(4.0)))
                .child(graph_element)
                .child(content_column),
        )
        .on_click(move |_, window, cx| {
            if is_wc {
                (cb_left.on_select_working_changes)(window, cx);
            } else if has_commit {
                (cb_left.on_select_commit)(commit_idx, window, cx);
            }
        })
        .on_mouse_down(
            MouseButton::Right,
            move |ev: &MouseDownEvent, window, cx| {
                if has_commit {
                    cx.stop_propagation();
                    (cb_right.on_context_menu)(commit_idx, ev.position, window, cx);
                }
            },
        )
        .into_any_element()
}

/// Callbacks for the Commit Details popover.
pub struct CommitPopoverCallbacks {
    pub on_close: Box<dyn Fn(&mut App)>,
    pub on_copy_hash: Box<dyn Fn(&str, &mut App)>,
    pub on_copy_message: Box<dyn Fn(&str, &mut App)>,
    pub on_select_file: Box<dyn Fn(&GitCommit, &str, &mut App)>,
}

pub fn render_commit_detail_popover(
    state: &CommitDetailPopoverState,
    theme: &'static Theme,
    callbacks: &Rc<CommitPopoverCallbacks>,
) -> AnyElement {
    let commit = &state.commit;
    let now_secs = now_unix_seconds();
    let date_text = format_popover_date(commit.timestamp, &commit.formatted_date, now_secs);
    let author_name = if commit.author_name.is_empty() {
        "unknown"
    } else {
        &commit.author_name
    };
    let border_color = theme.gutter_foreground.alpha(0.28);
    let add_color = diff_add_color(theme);
    let del_color = diff_del_color(theme);

    let file_count = if state.files.is_empty() {
        commit.files_changed
    } else {
        state.files.len()
    };
    let total_adds = if state.files.is_empty() {
        commit.additions
    } else {
        state.files.iter().map(|f| f.additions).sum::<usize>()
    };
    let total_dels = if state.files.is_empty() {
        commit.deletions
    } else {
        state.files.iter().map(|f| f.deletions).sum::<usize>()
    };

    let full_message = if commit.body.is_empty() {
        commit.summary.clone()
    } else {
        format!("{}\n\n{}", commit.summary, commit.body)
    };

    let cb_backdrop_left = Rc::clone(callbacks);
    let cb_backdrop_right = Rc::clone(callbacks);
    let cb_copy_hash = Rc::clone(callbacks);
    let cb_copy_msg = Rc::clone(callbacks);
    let hash_to_copy = commit.hash.clone();
    let copied_hash = state.copied_hash;
    let copied_message = state.copied_message;

    div()
        .id("commit-detail-popover-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            (cb_backdrop_left.on_close)(cx);
        })
        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
            (cb_backdrop_right.on_close)(cx);
        })
        .child(deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .position(state.anchor)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    div()
                        .id("commit-detail-popover-card")
                        .w(px(410.0))
                        .max_h(px(420.0))
                        .rounded(px(10.0))
                        .bg(theme.card_bg())
                        .border_1()
                        .border_color(border_color)
                        .shadow_lg()
                        .overflow_hidden()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .id("commit-detail-popover-scroll")
                                .w_full()
                                .max_h(px(420.0))
                                .overflow_y_scroll()
                                .track_scroll(&state.scroll_handle)
                                .px(px(14.0))
                                .py(px(12.0))
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                // Section 1: Author, Email, Date, Hash, Refs
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .flex_wrap()
                                                .child(
                                                    div()
                                                        .text_size(aera_ui::rem_px(11.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.foreground)
                                                        .child(author_name.to_string()),
                                                )
                                                .when(!commit.author_email.is_empty(), |row| {
                                                    row.child(
                                                        div()
                                                            .text_size(aera_ui::rem_px(11.0))
                                                            .text_color(
                                                                theme.foreground.alpha(0.55),
                                                            )
                                                            .child(format!(
                                                                "<{}>",
                                                                commit.author_email
                                                            )),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_size(aera_ui::rem_px(11.0))
                                                .text_color(theme.foreground.alpha(0.55))
                                                .child(date_text),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .flex_wrap()
                                                .child(
                                                    div()
                                                        .id("popover-hash-group")
                                                        .group("popover-hash")
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(4.0))
                                                        .child(
                                                            div()
                                                                .font(aera_ui::monospace_font())
                                                                .text_size(aera_ui::rem_px(11.0))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(theme.foreground)
                                                                .child(commit.short_hash.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .id("popover-copy-hash")
                                                                .w(px(16.0))
                                                                .h(px(16.0))
                                                                .rounded(px(4.0))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .cursor(CursorStyle::PointingHand)
                                                                .opacity(if state.copied_hash {
                                                                    1.0
                                                                } else {
                                                                    0.45
                                                                })
                                                                .group_hover("popover-hash", |s| {
                                                                    s.opacity(1.0)
                                                                })
                                                                .hover(|s| {
                                                                    s.bg(theme.button_hover_bg())
                                                                        .opacity(1.0)
                                                                })
                                                                .tooltip(move |_, cx| {
                                                                    HistoryTooltip::new(
                                                                        if copied_hash {
                                                                            "Copied"
                                                                        } else {
                                                                            "Copy Hash"
                                                                        },
                                                                        theme,
                                                                        cx,
                                                                    )
                                                                })
                                                                .on_click(move |_, _, cx| {
                                                                    (cb_copy_hash.on_copy_hash)(
                                                                        &hash_to_copy,
                                                                        cx,
                                                                    );
                                                                })
                                                                .child(render_icon(
                                                                    if state.copied_hash {
                                                                        Icon::Check
                                                                    } else {
                                                                        Icon::Copy
                                                                    },
                                                                    10.5,
                                                                    if state.copied_hash {
                                                                        add_color
                                                                    } else {
                                                                        theme.foreground.alpha(0.65)
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .children(commit.refs.iter().map(|r| {
                                                    let icon = if r.ref_type.is_tag() {
                                                        Icon::Tag
                                                    } else {
                                                        Icon::GitBranch
                                                    };
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(2.0))
                                                        .rounded(px(4.0))
                                                        .bg(theme.accent.alpha(0.14))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(3.0))
                                                        .child(render_icon(icon, 8.5, theme.accent))
                                                        .child(
                                                            div()
                                                                .text_size(aera_ui::rem_px(10.0))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(theme.accent)
                                                                .child(r.short_name.clone()),
                                                        )
                                                })),
                                        ),
                                )
                                .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(border_color))
                                // Section 2: Commit message
                                .child(
                                    div()
                                        .id("popover-message-group")
                                        .group("popover-msg")
                                        .w_full()
                                        .flex()
                                        .items_start()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(4.0))
                                                .child(
                                                    div()
                                                        .text_size(aera_ui::rem_px(12.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.foreground)
                                                        .child(commit.summary.clone()),
                                                )
                                                .when(!commit.body.is_empty(), |col| {
                                                    col.child(
                                                        div()
                                                            .font(aera_ui::monospace_font())
                                                            .text_size(aera_ui::rem_px(11.0))
                                                            .text_color(
                                                                theme.foreground.alpha(0.85),
                                                            )
                                                            .child(commit.body.clone()),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("popover-copy-msg")
                                                .w(px(18.0))
                                                .h(px(18.0))
                                                .rounded(px(4.0))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor(CursorStyle::PointingHand)
                                                .opacity(if state.copied_message {
                                                    1.0
                                                } else {
                                                    0.4
                                                })
                                                .group_hover("popover-msg", |s| s.opacity(1.0))
                                                .hover(|s| {
                                                    s.bg(theme.button_hover_bg()).opacity(1.0)
                                                })
                                                .tooltip(move |_, cx| {
                                                    HistoryTooltip::new(
                                                        if copied_message {
                                                            "Message Copied"
                                                        } else {
                                                            "Copy Message"
                                                        },
                                                        theme,
                                                        cx,
                                                    )
                                                })
                                                .on_click(move |_, _, cx| {
                                                    (cb_copy_msg.on_copy_message)(
                                                        &full_message,
                                                        cx,
                                                    );
                                                })
                                                .child(render_icon(
                                                    if state.copied_message {
                                                        Icon::Check
                                                    } else {
                                                        Icon::Copy
                                                    },
                                                    11.0,
                                                    if state.copied_message {
                                                        add_color
                                                    } else {
                                                        theme.foreground.alpha(0.65)
                                                    },
                                                )),
                                        ),
                                )
                                .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(border_color))
                                // Section 3: Changed files
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .px(px(4.0))
                                                .pb(px(2.0))
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .child(
                                                            div()
                                                                .text_size(aera_ui::rem_px(9.5))
                                                                .font_weight(FontWeight::BOLD)
                                                                .text_color(
                                                                    theme.foreground.alpha(0.55),
                                                                )
                                                                .child(format!(
                                                                    "CHANGED FILES ({file_count})"
                                                                )),
                                                        )
                                                        .when(state.is_loading_files, |el| {
                                                            el.child(
                                                                div()
                                                                    .text_size(aera_ui::rem_px(
                                                                        10.0,
                                                                    ))
                                                                    .text_color(
                                                                        theme
                                                                            .foreground
                                                                            .alpha(0.45),
                                                                    )
                                                                    .child("Loading..."),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .when(total_adds > 0, |el| {
                                                            el.child(
                                                                div()
                                                                    .font(aera_ui::monospace_font())
                                                                    .text_size(aera_ui::rem_px(
                                                                        10.5,
                                                                    ))
                                                                    .font_weight(FontWeight::BOLD)
                                                                    .text_color(add_color)
                                                                    .child(format!(
                                                                        "+{total_adds}"
                                                                    )),
                                                            )
                                                        })
                                                        .when(total_dels > 0, |el| {
                                                            el.child(
                                                                div()
                                                                    .font(aera_ui::monospace_font())
                                                                    .text_size(aera_ui::rem_px(
                                                                        10.5,
                                                                    ))
                                                                    .font_weight(FontWeight::BOLD)
                                                                    .text_color(del_color)
                                                                    .child(format!(
                                                                        "-{total_dels}"
                                                                    )),
                                                            )
                                                        }),
                                                ),
                                        )
                                        .children(state.files.iter().enumerate().map(
                                            |(idx, file)| {
                                                let file_name = file.file_name().to_string();
                                                let dir_path = file.directory_path().to_string();
                                                let file_path = file.path.clone();
                                                let commit_clone = commit.clone();
                                                let cb_file = Rc::clone(callbacks);
                                                let adds = file.additions;
                                                let dels = file.deletions;

                                                div()
                                                    .id(("popover-file-row", idx))
                                                    .w_full()
                                                    .px(px(6.0))
                                                    .py(px(3.5))
                                                    .rounded(px(4.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(6.0))
                                                    .cursor(CursorStyle::PointingHand)
                                                    .hover(|s| s.bg(theme.foreground.alpha(0.06)))
                                                    .on_click(move |_, _, cx| {
                                                        (cb_file.on_select_file)(
                                                            &commit_clone,
                                                            &file_path,
                                                            cx,
                                                        );
                                                    })
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(6.0))
                                                            .child(
                                                                aera_file_icons::render_file_icon(
                                                                    &file.path,
                                                                    12.0,
                                                                    theme.foreground.alpha(0.55),
                                                                ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(aera_ui::rem_px(
                                                                        11.0,
                                                                    ))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(theme.foreground)
                                                                    .flex_shrink_0()
                                                                    .child(file_name),
                                                            )
                                                            .when(!dir_path.is_empty(), |row| {
                                                                row.child(
                                                                    div()
                                                                        .flex_1()
                                                                        .min_w_0()
                                                                        .text_size(aera_ui::rem_px(
                                                                            10.0,
                                                                        ))
                                                                        .text_color(
                                                                            theme
                                                                                .foreground
                                                                                .alpha(0.45),
                                                                        )
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(dir_path),
                                                                )
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(5.0))
                                                            .when(adds > 0, |s| {
                                                                s.child(
                                                                    div()
                                                                        .font(
                                                                            aera_ui::monospace_font(
                                                                            ),
                                                                        )
                                                                        .text_size(aera_ui::rem_px(
                                                                            10.0,
                                                                        ))
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(add_color)
                                                                        .child(format!("+{adds}")),
                                                                )
                                                            })
                                                            .when(dels > 0, |s| {
                                                                s.child(
                                                                    div()
                                                                        .font(
                                                                            aera_ui::monospace_font(
                                                                            ),
                                                                        )
                                                                        .text_size(aera_ui::rem_px(
                                                                            10.0,
                                                                        ))
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(del_color)
                                                                        .child(format!("-{dels}")),
                                                                )
                                                            }),
                                                    )
                                            },
                                        )),
                                ),
                        ),
                ),
        ))
        .into_any_element()
}

/// Callbacks for the right-click commit context menu.
pub struct CommitContextMenuCallbacks {
    pub on_dismiss: Box<dyn Fn(&mut App)>,
    pub on_view_details: Box<dyn Fn(&GitCommit, Point<Pixels>, &mut App)>,
    pub on_copy_hash: Box<dyn Fn(&str, &mut App)>,
    pub on_copy_message: Box<dyn Fn(&str, &mut App)>,
}

pub fn render_commit_context_menu(
    menu: &CommitContextMenuState,
    theme: &'static Theme,
    callbacks: &Rc<CommitContextMenuCallbacks>,
) -> AnyElement {
    let commit = menu.commit.clone();
    let position = menu.position;
    let border_color = theme.gutter_foreground.alpha(0.28);

    let cb_left = Rc::clone(callbacks);
    let cb_right = Rc::clone(callbacks);
    let cb_details = Rc::clone(callbacks);
    let cb_hash = Rc::clone(callbacks);
    let cb_msg = Rc::clone(callbacks);

    let commit_for_details = commit.clone();
    let hash = commit.hash.clone();
    let short_hash = commit.short_hash;
    let summary = commit.summary;

    div()
        .id("commit-context-menu-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            (cb_left.on_dismiss)(cx);
        })
        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
            (cb_right.on_dismiss)(cx);
        })
        .child(deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .position(position)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    div()
                        .id("commit-context-menu-card")
                        .w(px(210.0))
                        .p(px(4.0))
                        .rounded(px(8.0))
                        .bg(theme.card_bg())
                        .border_1()
                        .border_color(border_color)
                        .shadow_lg()
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .id("commit-ctx-details")
                                .w_full()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .text_size(aera_ui::rem_px(12.0))
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .child("View Commit Details...")
                                .on_click(move |_, _, cx| {
                                    (cb_details.on_view_details)(&commit_for_details, position, cx);
                                }),
                        )
                        .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(border_color))
                        .child(
                            div()
                                .id("commit-ctx-copy-hash")
                                .w_full()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .text_size(aera_ui::rem_px(12.0))
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .child(format!("Copy Commit Hash ({short_hash})"))
                                .on_click(move |_, _, cx| {
                                    (cb_hash.on_copy_hash)(&hash, cx);
                                }),
                        )
                        .child(
                            div()
                                .id("commit-ctx-copy-msg")
                                .w_full()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .text_size(aera_ui::rem_px(12.0))
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .child("Copy Commit Message")
                                .on_click(move |_, _, cx| {
                                    (cb_msg.on_copy_message)(&summary, cx);
                                }),
                        ),
                ),
        ))
        .into_any_element()
}
