use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, BorderStyle, Bounds, Corners, DispatchPhase, Edges, Element, ElementId, FontStyle,
    FontWeight, GlobalElementId, HighlightStyle, Hsla, InspectorElementId, LayoutId,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, StyledText, TextLayout,
    UnderlineStyle, Window, fill, point, px, quad, size,
};

use crate::chat_list::ChatListState;

use crate::chat_search::ChatSearchResults;
use crate::model::{BlockKind, ChatBlockItem};
use crate::theme::ChatTheme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextAnchor {
    pub item_id: u64,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatSelection {
    pub anchor: TextAnchor,
    pub focus: TextAnchor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownLink {
    pub range: Range<usize>,
    pub url: String,
}

#[derive(Clone)]
pub struct RenderedTextBlock {
    pub item_id: u64,
    pub idx: usize,
    pub base_offset: usize,
    pub plain: SharedString,
    pub bounds: Bounds<Pixels>,
    pub layout: TextLayout,
    pub links: Vec<MarkdownLink>,
}

impl std::fmt::Debug for RenderedTextBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedTextBlock")
            .field("item_id", &self.item_id)
            .field("idx", &self.idx)
            .field("bounds", &self.bounds)
            .field("links", &self.links)
            .finish_non_exhaustive()
    }
}

type RowBoundsRegistry = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;
pub type QuoteBoundsRegistry = Rc<RefCell<Vec<(u64, Bounds<Pixels>)>>>;
type TextBlocksRegistry = Rc<RefCell<Vec<RenderedTextBlock>>>;
type MouseMoveCallback = Box<dyn FnMut(&MouseMoveEvent, &mut Window, &mut App) + 'static>;
type MouseUpCallback = Box<dyn FnMut(&MouseUpEvent, &mut Window, &mut App) + 'static>;
type PrepaintCallback = Box<dyn FnMut(&mut Window, &mut App) + 'static>;
pub type HighlightRuns = Vec<(Range<usize>, HighlightStyle)>;

pub struct PrepaintReset {
    registry: TextBlocksRegistry,
    row_bounds: RowBoundsRegistry,
    quote_bounds: QuoteBoundsRegistry,
    on_move: Option<MouseMoveCallback>,
    on_up: Option<MouseUpCallback>,
}

impl std::fmt::Debug for PrepaintReset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrepaintReset").finish_non_exhaustive()
    }
}

impl PrepaintReset {
    pub fn new(
        registry: TextBlocksRegistry,
        row_bounds: RowBoundsRegistry,
        quote_bounds: QuoteBoundsRegistry,
        on_move: impl FnMut(&MouseMoveEvent, &mut Window, &mut App) + 'static,
        on_up: impl FnMut(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            registry,
            row_bounds,
            quote_bounds,
            on_move: Some(Box::new(on_move)),
            on_up: Some(Box::new(on_up)),
        }
    }
}

impl Element for PrepaintReset {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(gpui::Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) {
        self.registry.borrow_mut().clear();
        self.row_bounds.borrow_mut().clear();
        self.quote_bounds.borrow_mut().clear();
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        if let Some(mut on_move) = self.on_move.take() {
            window.on_mouse_event::<MouseMoveEvent>(move |ev, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    on_move(ev, window, cx);
                }
            });
        }
        if let Some(mut on_up) = self.on_up.take() {
            window.on_mouse_event::<MouseUpEvent>(move |ev, phase, window, cx| {
                if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                    on_up(ev, window, cx);
                }
            });
        }
    }
}

pub struct PostListSync {
    list_state: ChatListState,
    show_scrollbar: bool,
    on_prepaint: Option<PrepaintCallback>,
}

impl std::fmt::Debug for PostListSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostListSync")
            .field("show_scrollbar", &self.show_scrollbar)
            .finish_non_exhaustive()
    }
}

impl PostListSync {
    pub fn new(
        list_state: ChatListState,
        show_scrollbar: bool,
        on_prepaint: impl FnMut(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            list_state,
            show_scrollbar,
            on_prepaint: Some(Box::new(on_prepaint)),
        }
    }
}

impl Element for PostListSync {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(gpui::Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(mut f) = self.on_prepaint.take() {
            f(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.show_scrollbar {
            return;
        }
        let vp = self.list_state.viewport_bounds();
        let max_y = self.list_state.max_offset_for_scrollbar().y.max(px(0.));
        let vp_h = vp.size.height;
        if max_y > px(1.) && vp_h > px(14.) {
            let count = self.list_state.item_count();
            let cur_y = if self.list_state.logical_scroll_top().item_ix >= count {
                max_y
            } else {
                let raw_y = -self.list_state.scroll_px_offset_for_scrollbar().y;
                if f32::from(raw_y).is_finite() {
                    raw_y.clamp(px(0.), max_y)
                } else {
                    px(0.)
                }
            };
            let max_f: f32 = max_y.into();
            let vp_f: f32 = vp_h.into();
            let cur_f: f32 = cur_y.into();
            if !max_f.is_finite() || !vp_f.is_finite() || !cur_f.is_finite() || vp_f <= 0.0 {
                return;
            }
            let min_thumb = 28.0_f32.min(vp_f);
            let thumb_h = (vp_f * (vp_f / (max_f + vp_f))).clamp(min_thumb, vp_f);
            let max_travel = (vp_f - thumb_h).max(0.0);
            let top_off = if max_f > 0.0 {
                (cur_f / max_f).clamp(0.0, 1.0) * max_travel
            } else {
                0.0
            };
            let thumb_bounds = Bounds::new(
                gpui::point(vp.right() - px(8.), vp.top() + px(top_off)),
                size(px(6.), px(thumb_h)),
            );
            let theme = ChatTheme::global(cx);
            window.paint_quad(quad(
                thumb_bounds,
                Corners::all(px(3.)),
                theme.scrollbar,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        }
    }
}

pub struct TrackRowBounds<E> {
    inner: E,
    row_idx: usize,
    row_bounds: RowBoundsRegistry,
}

impl<E> std::fmt::Debug for TrackRowBounds<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackRowBounds")
            .field("row_idx", &self.row_idx)
            .finish_non_exhaustive()
    }
}

impl<E> TrackRowBounds<E> {
    pub fn new(row_idx: usize, row_bounds: RowBoundsRegistry, inner: E) -> Self {
        Self {
            inner,
            row_idx,
            row_bounds,
        }
    }
}

impl<E: Element> Element for TrackRowBounds<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.inner.id()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.inner.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self
            .inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx);
        self.row_bounds.borrow_mut().push((self.row_idx, bounds));
        state
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
    }
}

pub struct TrackQuoteBounds<E> {
    inner: E,
    draft_id: u64,
    quote_bounds: QuoteBoundsRegistry,
}

impl<E> std::fmt::Debug for TrackQuoteBounds<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackQuoteBounds")
            .field("draft_id", &self.draft_id)
            .finish_non_exhaustive()
    }
}

impl<E> TrackQuoteBounds<E> {
    pub fn new(draft_id: u64, quote_bounds: QuoteBoundsRegistry, inner: E) -> Self {
        Self {
            inner,
            draft_id,
            quote_bounds,
        }
    }
}

impl<E: Element> Element for TrackQuoteBounds<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.inner.id()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.inner.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self
            .inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx);
        self.quote_bounds.borrow_mut().push((self.draft_id, bounds));
        state
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
    }
}

pub struct SelectableText {
    inner: StyledText,
    item_id: u64,
    item_idx: usize,
    base_offset: usize,
    plain: SharedString,
    links: Vec<MarkdownLink>,
    sel_range: Option<Range<usize>>,
    quote_ranges: Vec<Range<usize>>,
    search_results: Option<ChatSearchResults>,
    registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
}

impl std::fmt::Debug for SelectableText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectableText")
            .field("item_id", &self.item_id)
            .field("item_idx", &self.item_idx)
            .field("base_offset", &self.base_offset)
            .field("links", &self.links)
            .field("sel_range", &self.sel_range)
            .field("quote_ranges", &self.quote_ranges)
            .finish_non_exhaustive()
    }
}

impl SelectableText {
    pub fn new(
        inner: StyledText,
        item_id: u64,
        item_idx: usize,
        plain: SharedString,
        links: Vec<MarkdownLink>,
        sel_range: Option<Range<usize>>,
        registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
    ) -> Self {
        Self {
            inner,
            item_id,
            item_idx,
            base_offset: 0,
            plain,
            links,
            sel_range,
            quote_ranges: Vec::new(),
            search_results: None,
            registry,
        }
    }

    pub fn with_base_offset(mut self, base_offset: usize) -> Self {
        self.base_offset = base_offset;
        self
    }

    pub fn with_quote_ranges(mut self, quote_ranges: Vec<Range<usize>>) -> Self {
        self.quote_ranges = quote_ranges;
        self
    }

    pub fn with_search_results(mut self, search_results: Option<ChatSearchResults>) -> Self {
        self.search_results = search_results;
        self
    }
}

/// Paints background quads behind `StyledText` using its already-shaped
/// `TextLayout` so highlight boundaries never split `TextRun`s or alter line wrapping.
fn paint_text_range(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    bg: Hsla,
    window: &mut Window,
) {
    let line_height = layout.line_height();
    let mut cur_y = bounds.top();
    let mut line_start = 0usize;

    for line in layout.line_layouts() {
        let line_len = line.len();
        let line_end = line_start + line_len;
        let line_sz = line.size(line_height);

        if sel.start < line_end && sel.end > line_start {
            let s0 = sel.start.max(line_start) - line_start;
            let s1 = sel.end.min(line_end) - line_start;
            if let (Some(p0), Some(p1)) = (
                line.position_for_index(s0, line_height),
                line.position_for_index(s1, line_height),
            ) {
                if (p1.y - p0.y).abs() < px(1.) {
                    window.paint_quad(fill(
                        Bounds::from_corners(
                            point(bounds.left() + p0.x, cur_y + p0.y),
                            point(bounds.left() + p1.x, cur_y + p0.y + line_height),
                        ),
                        bg,
                    ));
                } else {
                    window.paint_quad(fill(
                        Bounds::from_corners(
                            point(bounds.left() + p0.x, cur_y + p0.y),
                            point(bounds.right(), cur_y + p0.y + line_height),
                        ),
                        bg,
                    ));
                    if p1.y > p0.y + line_height {
                        window.paint_quad(fill(
                            Bounds::from_corners(
                                point(bounds.left(), cur_y + p0.y + line_height),
                                point(bounds.right(), cur_y + p1.y),
                            ),
                            bg,
                        ));
                    }
                    if p1.x > px(0.) {
                        window.paint_quad(fill(
                            Bounds::from_corners(
                                point(bounds.left(), cur_y + p1.y),
                                point(bounds.left() + p1.x, cur_y + p1.y + line_height),
                            ),
                            bg,
                        ));
                    }
                }
            }
        }

        cur_y += line_sz.height;
        line_start = line_end + 1;
    }
}

impl Element for SelectableText {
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
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx);
        self.registry.borrow_mut().push(RenderedTextBlock {
            item_id: self.item_id,
            idx: self.item_idx,
            base_offset: self.base_offset,
            plain: self.plain.clone(),
            bounds,
            layout: self.inner.layout().clone(),
            links: std::mem::take(&mut self.links),
        });
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
        let theme = ChatTheme::global(cx);
        if let Some(ref res) = self.search_results {
            let start = res.matches.partition_point(|m| m.item_idx < self.item_idx);
            let seg_start = self.base_offset;
            let seg_end = seg_start + self.plain.len();
            for (offset, m) in res.matches[start..].iter().enumerate() {
                if m.item_idx != self.item_idx {
                    break;
                }
                let local_s = m.start_col.max(seg_start);
                let local_e = m.end_col.min(seg_end);
                if local_s < local_e {
                    let is_current = res.current == Some(start + offset);
                    let bg = if is_current {
                        theme.search_match_active_bg
                    } else {
                        theme.search_match_bg
                    };
                    paint_text_range(
                        self.inner.layout(),
                        bounds,
                        &((local_s - seg_start)..(local_e - seg_start)),
                        bg,
                        window,
                    );
                }
            }
        }
        for qr in &self.quote_ranges {
            let s = qr.start.min(self.plain.len());
            let e = qr.end.min(self.plain.len());
            if s < e {
                paint_text_range(
                    self.inner.layout(),
                    bounds,
                    &(s..e),
                    theme.accent.opacity(0.22),
                    window,
                );
            }
        }
        if let Some(sel) = self.sel_range.as_ref().filter(|r| !r.is_empty()) {
            paint_text_range(
                self.inner.layout(),
                bounds,
                sel,
                theme.selection_bg,
                window,
            );
        }
    }
}

/// Parses inline markdown (`# ` headings, `**bold**`, `` `code` ``, `[label](url)`) into plain
/// display text, non-overlapping highlight spans, and link ranges so layout offsets match 1:1.
pub fn parse_markdown_inline(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let (plain, highlights, _) = parse_markdown_inline_with_links(src, base_color, bold_color);
    (plain, highlights)
}

pub fn parse_markdown_inline_with_links(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    parse_markdown_inline_with_links_streaming(src, base_color, bold_color, false)
}

pub fn parse_markdown_inline_with_links_themed(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Hsla,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    parse_markdown_inline_with_links_streaming_themed(
        src,
        base_color,
        bold_color,
        link_color,
        code_color,
        code_bg,
        false,
    )
}

pub fn parse_markdown_inline_with_links_streaming(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
    allow_incomplete_links: bool,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    let defaults = ChatTheme::vesper();
    parse_markdown_inline_with_links_streaming_themed(
        src,
        base_color,
        bold_color,
        defaults.info,
        defaults.success,
        defaults.control,
        allow_incomplete_links,
    )
}

pub fn parse_markdown_inline_with_links_streaming_themed(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Hsla,
    allow_incomplete_links: bool,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    let mut trimmed = src.trim_end();
    for prefix in ["### ", "## ", "# "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            trimmed = rest;
            break;
        }
    }

    parse_inline_fragment_themed(
        trimmed,
        base_color,
        bold_color,
        link_color,
        code_color,
        code_bg,
        allow_incomplete_links,
    )
}

pub fn parse_inline_fragment_themed(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Hsla,
    allow_incomplete_links: bool,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    let trimmed = src.trim_end();
    let mut plain = String::with_capacity(trimmed.len());
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut links: Vec<MarkdownLink> = Vec::new();
    parse_inline_span(
        trimmed,
        InlineParseCtx {
            bold_color,
            link_color,
            code_color,
            code_bg,
            bold: false,
            italic: false,
            allow_incomplete_links,
        },
        &mut plain,
        &mut highlights,
        &mut links,
    );

    if highlights.is_empty() && !plain.is_empty() {
        highlights.push((
            0..plain.len(),
            HighlightStyle {
                color: Some(base_color),
                ..Default::default()
            },
        ));
    }

    (plain, highlights, links)
}

#[derive(Clone, Debug)]
pub struct TableCellLayout {
    pub plain: String,
    pub highlights: HighlightRuns,
    pub links: Vec<MarkdownLink>,
    pub base_offset: usize,
}

#[derive(Clone, Debug)]
pub struct ParsedTableLayout {
    pub alignments: Vec<crate::markdown::TableAlign>,
    pub header_cells: Vec<TableCellLayout>,
    pub body_rows: Vec<Vec<TableCellLayout>>,
    pub plain_text: String,
}

#[allow(clippy::too_many_arguments)]
pub fn build_table_layout(
    markdown: &str,
    header_color: Hsla,
    body_color: Hsla,
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Hsla,
    allow_incomplete_links: bool,
) -> Option<ParsedTableLayout> {
    let parsed = crate::markdown::parse_table_block(markdown)?;
    let mut plain_text = String::new();

    let mut header_cells = Vec::with_capacity(parsed.headers.len());
    for (col_ix, cell_md) in parsed.headers.iter().enumerate() {
        if col_ix > 0 {
            plain_text.push('\t');
        }
        let base_offset = plain_text.len();
        let (cell_plain, highlights, links) = parse_inline_fragment_themed(
            cell_md,
            header_color,
            bold_color,
            link_color,
            code_color,
            code_bg,
            allow_incomplete_links,
        );
        plain_text.push_str(&cell_plain);
        header_cells.push(TableCellLayout {
            plain: cell_plain,
            highlights,
            links,
            base_offset,
        });
    }

    let mut body_rows = Vec::with_capacity(parsed.rows.len());
    for row in &parsed.rows {
        plain_text.push('\n');
        let mut row_cells = Vec::with_capacity(row.len());
        for (col_ix, cell_md) in row.iter().enumerate() {
            if col_ix > 0 {
                plain_text.push('\t');
            }
            let base_offset = plain_text.len();
            let (cell_plain, highlights, links) = parse_inline_fragment_themed(
                cell_md,
                body_color,
                bold_color,
                link_color,
                code_color,
                code_bg,
                allow_incomplete_links,
            );
            plain_text.push_str(&cell_plain);
            row_cells.push(TableCellLayout {
                plain: cell_plain,
                highlights,
                links,
                base_offset,
            });
        }
        body_rows.push(row_cells);
    }

    Some(ParsedTableLayout {
        alignments: parsed.alignments,
        header_cells,
        body_rows,
        plain_text,
    })
}

fn find_closing_single_star(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            if bytes[i..].starts_with(b"**") {
                i += 2;
                continue;
            }
            if !s[..i].ends_with(char::is_whitespace) {
                return Some(i);
            }
        }
        let ch = s[i..].chars().next()?;
        i += ch.len_utf8();
    }
    None
}

fn fill_span_gaps(
    start: usize,
    end: usize,
    prev_hl_len: usize,
    style: HighlightStyle,
    highlights: &mut Vec<(Range<usize>, HighlightStyle)>,
) {
    if start >= end {
        return;
    }
    if highlights.len() == prev_hl_len {
        highlights.push((start..end, style));
        return;
    }
    let mut cursor = start;
    let mut extra = Vec::new();
    for (range, _) in &highlights[prev_hl_len..] {
        if cursor < range.start {
            extra.push((cursor..range.start, style));
        }
        cursor = cursor.max(range.end);
    }
    if cursor < end {
        extra.push((cursor..end, style));
    }
    highlights.extend(extra);
    highlights[prev_hl_len..].sort_by_key(|(r, _)| r.start);
}

#[derive(Clone, Copy)]
struct InlineParseCtx {
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Hsla,
    bold: bool,
    italic: bool,
    allow_incomplete_links: bool,
}

fn parse_inline_span(
    src: &str,
    ctx: InlineParseCtx,
    plain: &mut String,
    highlights: &mut Vec<(Range<usize>, HighlightStyle)>,
    links: &mut Vec<MarkdownLink>,
) {
    let bytes = src.as_bytes();
    let mut i = 0;
    let font_weight = ctx.bold.then_some(FontWeight::BOLD);
    let font_style = ctx.italic.then_some(FontStyle::Italic);

    while i < bytes.len() {
        if bytes[i] == b'['
            && let Some((label, url, consumed)) =
                parse_markdown_link(&src[i..], ctx.allow_incomplete_links)
        {
            let start = plain.len();
            plain.push_str(label);
            let end = plain.len();
            if start < end {
                let link_color = ctx.link_color;
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(link_color),
                        font_weight,
                        font_style,
                        underline: Some(UnderlineStyle {
                            thickness: px(1.),
                            color: Some(link_color),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                ));
                if let Some(url) = url {
                    links.push(MarkdownLink {
                        range: start..end,
                        url: url.to_string(),
                    });
                }
            }
            i += consumed;
            continue;
        }
        if bytes[i..].starts_with(b"**")
            && !ctx.bold
            && let Some(end_rel) = src[i + 2..].find("**")
        {
            let inner = &src[i + 2..i + 2 + end_rel];
            let start = plain.len();
            let prev_hl_len = highlights.len();
            parse_inline_span(
                inner,
                InlineParseCtx {
                    bold: true,
                    allow_incomplete_links: false,
                    ..ctx
                },
                plain,
                highlights,
                links,
            );
            let end = plain.len();
            fill_span_gaps(
                start,
                end,
                prev_hl_len,
                HighlightStyle {
                    color: Some(ctx.bold_color),
                    font_weight: Some(FontWeight::BOLD),
                    font_style,
                    ..Default::default()
                },
                highlights,
            );
            i += 2 + end_rel + 2;
            continue;
        }
        if bytes[i] == b'*'
            && !ctx.italic
            && !bytes[i..].starts_with(b"**")
            && !src[i + 1..].is_empty()
            && !src[i + 1..].starts_with(char::is_whitespace)
            && let Some(end_rel) = find_closing_single_star(&src[i + 1..])
        {
            let inner = &src[i + 1..i + 1 + end_rel];
            let start = plain.len();
            let prev_hl_len = highlights.len();
            parse_inline_span(
                inner,
                InlineParseCtx {
                    italic: true,
                    allow_incomplete_links: false,
                    ..ctx
                },
                plain,
                highlights,
                links,
            );
            let end = plain.len();
            fill_span_gaps(
                start,
                end,
                prev_hl_len,
                HighlightStyle {
                    color: ctx.bold.then_some(ctx.bold_color),
                    font_weight,
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                },
                highlights,
            );
            i += 1 + end_rel + 1;
            continue;
        }
        if bytes[i] == b'`'
            && let Some(end_rel) = src[i + 1..].find('`')
        {
            let inner = &src[i + 1..i + 1 + end_rel];
            let start = plain.len();
            plain.push_str(inner);
            let end = plain.len();
            if start < end {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(ctx.code_color),
                        background_color: Some(ctx.code_bg),
                        font_weight,
                        font_style,
                        ..Default::default()
                    },
                ));
            }
            i += 1 + end_rel + 1;
            continue;
        }
        let Some(ch) = src[i..].chars().next() else {
            break;
        };
        plain.push(ch);
        i += ch.len_utf8();
    }
}

fn parse_markdown_link(input: &str, allow_incomplete: bool) -> Option<(&str, Option<&str>, usize)> {
    let rest = input.strip_prefix('[')?;
    let mut label_end = None;
    let mut i = 0;
    let bytes = rest.as_bytes();
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' | b'[' => return None,
            b'\\' if i + 1 < bytes.len() => i += 2,
            b']' => {
                label_end = Some(i);
                break;
            }
            _ => i += 1,
        }
    }
    let label_end = label_end?;
    let raw_label = &rest[..label_end];
    let after_bracket = &rest[label_end + 1..];
    let url_start = after_bracket.strip_prefix('(')?;
    let mut depth = 1usize;
    let mut url_end = None;
    for (idx, b) in url_start.bytes().enumerate() {
        match b {
            b'\n' | b'\r' | b' ' | b'\t' => return None,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    url_end = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let label = raw_label
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .or_else(|| {
            raw_label
                .strip_prefix("**")
                .and_then(|s| s.strip_suffix("**"))
        })
        .unwrap_or(raw_label);

    if let Some(url_end) = url_end {
        let url = &url_start[..url_end];
        if url.is_empty() {
            return None;
        }
        let consumed = 1 + label_end + 1 + 1 + url_end + 1;
        Some((label, Some(url), consumed))
    } else if allow_incomplete && !label.is_empty() {
        // Streaming link whose URL has started (`[label](partial...`) but `)` has not arrived yet:
        // render `label` cleanly without flashing raw `(file:///...)` until the closing paren arrives.
        Some((label, None, input.len()))
    } else {
        None
    }
}

pub fn plain_text_for_item(item: &ChatBlockItem) -> Option<String> {
    match item.kind {
        BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
            let (plain, _) =
                parse_markdown_inline(&item.markdown, gpui::black(), gpui::black());
            Some(plain)
        }
        BlockKind::Quote => {
            if let Some(focused) = crate::quote::extract_focused_quote(&item.raw_text) {
                Some(focused.context_text)
            } else {
                let (plain, _) =
                    parse_markdown_inline(&item.markdown, gpui::black(), gpui::black());
                Some(plain)
            }
        }
        BlockKind::Code => Some(item.raw_text.clone()),
        BlockKind::Table => {
            let defaults = ChatTheme::vesper();
            if let Some(layout) = build_table_layout(
                &item.markdown,
                gpui::black(),
                gpui::black(),
                gpui::black(),
                defaults.info,
                defaults.success,
                defaults.control,
                false,
            ) {
                Some(layout.plain_text)
            } else {
                let (plain, _) =
                    parse_markdown_inline(&item.markdown, gpui::black(), gpui::black());
                Some(plain)
            }
        }
        _ => None,
    }
}

/// Merges a selection background range with existing non-overlapping highlights,
/// producing strictly sorted, non-overlapping spans required by `StyledText::with_highlights`.
pub fn merge_selection_highlights(
    text_len: usize,
    base: Vec<(Range<usize>, HighlightStyle)>,
    sel: Option<Range<usize>>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(sel) = sel.filter(|r| !r.is_empty() && r.start < text_len) else {
        return base;
    };
    let sel_start = sel.start.min(text_len);
    let sel_end = sel.end.min(text_len);
    let sel_bg: Hsla = ChatTheme::vesper().selection_bg;

    let mut pts = Vec::with_capacity(base.len() * 2 + 4);
    pts.push(0);
    pts.push(text_len);
    pts.push(sel_start);
    pts.push(sel_end);
    for (r, _) in &base {
        pts.push(r.start.min(text_len));
        pts.push(r.end.min(text_len));
    }
    pts.sort_unstable();
    pts.dedup();

    let mut out = Vec::with_capacity(pts.len());
    for win in pts.windows(2) {
        let a = win[0];
        let b = win[1];
        if a >= b {
            continue;
        }
        let in_sel = a >= sel_start && b <= sel_end;
        let base_style = base
            .iter()
            .find(|(r, _)| a >= r.start && b <= r.end)
            .map(|(_, s)| *s);

        match (base_style, in_sel) {
            (Some(mut style), true) => {
                style.background_color = Some(sel_bg);
                out.push((a..b, style));
            }
            (Some(style), false) => out.push((a..b, style)),
            (None, true) => out.push((
                a..b,
                HighlightStyle {
                    background_color: Some(sel_bg),
                    ..Default::default()
                },
            )),
            (None, false) => {}
        }
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedSelection {
    pub start_ix: usize,
    pub end_ix: usize,
    pub start_offset: usize,
    pub end_offset: usize,
}

impl ResolvedSelection {
    pub fn range_for_index(&self, item_idx: usize, plain_len: usize) -> Option<Range<usize>> {
        if item_idx < self.start_ix || item_idx > self.end_ix {
            return None;
        }
        let s = if item_idx == self.start_ix {
            self.start_offset.min(plain_len)
        } else {
            0
        };
        let e = if item_idx == self.end_ix {
            self.end_offset.min(plain_len)
        } else {
            plain_len
        };
        (s < e).then_some(s..e)
    }
}

impl ChatSelection {
    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    pub fn ordered(
        &self,
        items: &[ChatBlockItem],
    ) -> Option<(usize, usize, TextAnchor, TextAnchor)> {
        let mut a_ix = None;
        let mut f_ix = None;
        for (ix, item) in items.iter().enumerate() {
            if item.id == self.anchor.item_id {
                a_ix = Some(ix);
            }
            if item.id == self.focus.item_id {
                f_ix = Some(ix);
            }
            if a_ix.is_some() && f_ix.is_some() {
                break;
            }
        }
        let (a_ix, f_ix) = (a_ix?, f_ix?);
        if (a_ix, self.anchor.offset) <= (f_ix, self.focus.offset) {
            Some((a_ix, f_ix, self.anchor, self.focus))
        } else {
            Some((f_ix, a_ix, self.focus, self.anchor))
        }
    }

    pub fn resolve(&self, items: &[ChatBlockItem]) -> Option<ResolvedSelection> {
        let (start_ix, end_ix, start, end) = self.ordered(items)?;
        Some(ResolvedSelection {
            start_ix,
            end_ix,
            start_offset: start.offset,
            end_offset: end.offset,
        })
    }

    #[allow(dead_code)]
    pub fn range_for_item(
        &self,
        item_idx: usize,
        plain_len: usize,
        items: &[ChatBlockItem],
    ) -> Option<Range<usize>> {
        self.resolve(items)?.range_for_index(item_idx, plain_len)
    }

    pub fn extract_text(&self, items: &[ChatBlockItem]) -> String {
        let Some((start_ix, end_ix, start, end)) = self.ordered(items) else {
            return String::new();
        };
        let mut parts = Vec::new();
        for (ix, item) in items.iter().enumerate().take(end_ix + 1).skip(start_ix) {
            let Some(plain) = plain_text_for_item(item) else {
                continue;
            };
            let s = if ix == start_ix {
                clamp_char_boundary(&plain, start.offset)
            } else {
                0
            };
            let e = if ix == end_ix {
                clamp_char_boundary(&plain, end.offset)
            } else {
                plain.len()
            };
            if s < e {
                parts.push(plain[s..e].to_string());
            }
        }
        parts.join("\n")
    }

    pub fn pill_anchor_bounds(
        &self,
        blocks: &[RenderedTextBlock],
        items: &[ChatBlockItem],
    ) -> Option<Bounds<Pixels>> {
        let resolved = self.resolve(items)?;
        let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
        sorted.sort_by_key(|b| (b.idx, b.base_offset));

        for blk in sorted {
            let Some(item_range) =
                resolved.range_for_index(blk.idx, blk.base_offset + blk.plain.len())
            else {
                continue;
            };
            let s = item_range.start.max(blk.base_offset);
            let e = item_range.end.min(blk.base_offset + blk.plain.len());
            if s >= e {
                continue;
            }
            let local_sel = (s - blk.base_offset)..(e - blk.base_offset);
            if let Some(rect) = selection_range_bounds(&blk.layout, blk.bounds, &local_sel) {
                return Some(rect);
            }
        }
        None
    }
}

fn selection_range_bounds(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
) -> Option<Bounds<Pixels>> {
    let line_height = layout.line_height();
    let mut cur_y = bounds.top();
    let mut line_start = 0usize;
    let mut acc: Option<Bounds<Pixels>> = None;

    for line in layout.line_layouts() {
        let line_len = line.len();
        let line_end = line_start + line_len;
        let line_sz = line.size(line_height);

        if sel.start < line_end && sel.end > line_start {
            let s0 = sel.start.max(line_start) - line_start;
            let s1 = sel.end.min(line_end) - line_start;
            if let (Some(p0), Some(p1)) = (
                line.position_for_index(s0, line_height),
                line.position_for_index(s1, line_height),
            ) {
                let line_rect = if (p1.y - p0.y).abs() < px(1.) {
                    Bounds::from_corners(
                        point(bounds.left() + p0.x, cur_y + p0.y),
                        point(bounds.left() + p1.x, cur_y + p0.y + line_height),
                    )
                } else {
                    Bounds::from_corners(
                        point(bounds.left() + p0.x, cur_y + p0.y),
                        point(bounds.right(), cur_y + p0.y + line_height),
                    )
                };
                acc = Some(match acc {
                    Some(prev) => prev.union(&line_rect),
                    None => line_rect,
                });
                // Anchor near the top/first selected line so the floating pill stays close to the start.
                if acc.is_some() {
                    return acc;
                }
            }
        }

        cur_y += line_sz.height;
        line_start = line_end + 1;
    }

    acc
}

pub fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub fn word_range_at(s: &str, raw_offset: usize) -> Range<usize> {
    if s.is_empty() {
        return 0..0;
    }
    let off = clamp_char_boundary(s, raw_offset).min(s.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '_';

    let probe = if off == s.len() {
        s.char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
    } else {
        off
    };
    let Some(ch) = s[probe..].chars().next() else {
        return off..off;
    };
    if !is_word(ch) {
        let next = probe + ch.len_utf8();
        return probe..next;
    }

    let start = s[..probe]
        .char_indices()
        .rev()
        .find(|(_, c)| !is_word(*c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let end = s[probe..]
        .char_indices()
        .find(|(_, c)| !is_word(*c))
        .map(|(i, _)| probe + i)
        .unwrap_or(s.len());
    start..end
}

/// Strict hit-test for double/triple clicks: only matches when `pos` lands
/// directly on a text block's rendered text, never falling back to a neighboring block.
pub fn hit_test_direct(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<TextAnchor> {
    let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.idx, b.base_offset));
    for blk in &sorted {
        if blk.bounds.contains(&pos)
            && let Ok(idx) = blk.layout.index_for_position(pos)
        {
            return Some(TextAnchor {
                item_id: blk.item_id,
                offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
            });
        }
    }
    None
}

fn horizontal_distance(bounds: Bounds<Pixels>, x: Pixels) -> Pixels {
    if x < bounds.left() {
        bounds.left() - x
    } else if x > bounds.right() {
        x - bounds.right()
    } else {
        px(0.)
    }
}

pub fn hit_test_blocks(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<TextAnchor> {
    if blocks.is_empty() {
        return None;
    }
    let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.idx, b.base_offset));

    // Exact 2D containment (handles multi-column table cells sharing a Y band)
    for blk in &sorted {
        if blk.bounds.contains(&pos) {
            let idx = match blk.layout.index_for_position(pos) {
                Ok(i) | Err(i) => i,
            };
            return Some(TextAnchor {
                item_id: blk.item_id,
                offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
            });
        }
    }

    // Vertical band overlap: pick the cell/block closest in X (identical to first match for 1D blocks)
    let mut y_match: Option<(&RenderedTextBlock, Pixels)> = None;
    for &blk in &sorted {
        if pos.y >= blk.bounds.top() && pos.y <= blk.bounds.bottom() {
            let dx = horizontal_distance(blk.bounds, pos.x);
            if y_match.is_none_or(|(_, best_dx)| dx < best_dx) {
                y_match = Some((blk, dx));
            }
        }
    }
    if let Some((blk, _)) = y_match {
        let idx = match blk.layout.index_for_position(pos) {
            Ok(i) | Err(i) => i,
        };
        return Some(TextAnchor {
            item_id: blk.item_id,
            offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
        });
    }

    // Above first visible text block -> start of first block; in gap -> start of next block (closest column in X)
    if let Some(&first_after) = sorted.iter().find(|blk| pos.y < blk.bounds.top()) {
        let mut best = first_after;
        let mut best_dx = horizontal_distance(first_after.bounds, pos.x);
        for &blk in &sorted {
            if blk.item_id == first_after.item_id
                && pos.y < blk.bounds.top()
                && blk.bounds.top() < first_after.bounds.bottom()
            {
                let dx = horizontal_distance(blk.bounds, pos.x);
                if dx < best_dx {
                    best = blk;
                    best_dx = dx;
                }
            }
        }
        return Some(TextAnchor {
            item_id: best.item_id,
            offset: best.base_offset,
        });
    }

    // Below last visible text block -> end of last block
    let last = sorted.last()?;
    Some(TextAnchor {
        item_id: last.item_id,
        offset: last.base_offset + last.plain.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChatSessionModel;

    #[test]
    fn merges_selection_into_sorted_non_overlapping_ranges() {
        let text = "Hello bold world";
        let base = vec![(
            6..10,
            HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
        )];
        let merged = merge_selection_highlights(text.len(), base, Some(3..8));
        let mut cursor = 0;
        for (r, _) in &merged {
            assert!(r.start >= cursor && r.start < r.end && r.end <= text.len());
            cursor = r.end;
        }
        assert_eq!(merged.len(), 3); // 3..6, 6..8 (bold+sel), 8..10 (bold)
        assert!(merged[0].1.background_color.is_some());
        assert!(merged[1].1.background_color.is_some());
        assert_eq!(merged[1].1.font_weight, Some(FontWeight::BOLD));
        assert!(merged[2].1.background_color.is_none());
        assert_eq!(merged[2].1.font_weight, Some(FontWeight::BOLD));
    }

    #[test]
    fn extracts_cross_block_selection_even_reversed() {
        let mut model = ChatSessionModel::default();
        model.load_initial_demo();
        let text_indices: Vec<usize> = model
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, b)| plain_text_for_item(b).map(|_| i))
            .take(3)
            .collect();
        assert!(text_indices.len() >= 2);
        let first_id = model.items[text_indices[0]].id;
        let second_id = model.items[text_indices[1]].id;
        let second_plain = plain_text_for_item(&model.items[text_indices[1]]).expect("text block");

        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: second_id,
                offset: second_plain.len().min(6),
            },
            focus: TextAnchor {
                item_id: first_id,
                offset: 0,
            },
        };
        let extracted = sel.extract_text(&model.items);
        assert!(extracted.contains('\n'));
        assert!(!extracted.is_empty());
    }

    #[test]
    fn double_click_word_boundary_works_for_cyrillic_and_identifiers() {
        let s = "Привет, gpui_list!";
        let r1 = word_range_at(s, 4);
        assert_eq!(&s[r1], "Привет");
        let r2 = word_range_at(s, "Привет, g".len() + 3);
        assert_eq!(&s[r2], "gpui_list");
    }

    #[test]
    fn parses_markdown_links_cleanly() {
        let src = "- ([chat_selection.rs](file:///tmp/chat_selection.rs), [chat_view.rs](file:///tmp/chat_view.rs)):";
        let (plain, _hl, links) = parse_markdown_inline_with_links(src, gpui::black(), gpui::black());
        assert_eq!(plain, "- (chat_selection.rs, chat_view.rs):");
        assert_eq!(links.len(), 2);
        assert_eq!(&plain[links[0].range.clone()], "chat_selection.rs");
        assert_eq!(links[0].url, "file:///tmp/chat_selection.rs");
        assert_eq!(&plain[links[1].range.clone()], "chat_view.rs");
        assert_eq!(links[1].url, "file:///tmp/chat_view.rs");
    }

    #[test]
    fn parses_nested_bold_italic_code_and_links() {
        let src = "- **`agent_panel.rs`**: **[src/git.rs](file:///tmp/git.rs):** *hi `x`*";
        let (plain, _hl, links) = parse_markdown_inline_with_links(src, gpui::black(), gpui::black());
        assert_eq!(plain, "- agent_panel.rs: src/git.rs: hi x");
        assert_eq!(links.len(), 1);
        assert_eq!(&plain[links[0].range.clone()], "src/git.rs");
        assert_eq!(links[0].url, "file:///tmp/git.rs");
    }

    #[test]
    fn hides_incomplete_streaming_link_url_until_closing_paren() {
        let partial =
            "- [acp_mock.rs](file:///workspace/crates/aera-agent-chat/src/acp_mock.rs#L85-L14";
        let (plain_stream, hl_stream, links_stream) =
            parse_markdown_inline_with_links_streaming(partial, gpui::black(), gpui::black(), true);
        assert_eq!(plain_stream, "- acp_mock.rs");
        assert!(links_stream.is_empty());
        assert_eq!(hl_stream.len(), 1);
        assert_eq!(hl_stream[0].0, 2..plain_stream.len());

        // Finished messages never hide unclosed links, and spaces invalidate partial link URLs.
        let (plain_done, _, _) =
            parse_markdown_inline_with_links_streaming(partial, gpui::black(), gpui::black(), false);
        assert_eq!(plain_done, partial);

        let with_space = "- [foo](not a url";
        let (plain_space, _, _) = parse_markdown_inline_with_links_streaming(
            with_space,
            gpui::black(),
            gpui::black(),
            true,
        );
        assert_eq!(plain_space, with_space);
    }

    #[test]
    fn table_plain_text_and_offsets_produce_clean_tsv_and_selection() {
        use crate::model::{AuthorRole, ChatBlockItem};

        let item = ChatBlockItem {
            id: 42,
            kind: BlockKind::Table,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: true,
            is_last_in_turn: true,
            markdown: "| Name | Info |\n|---|---|\n| **Alpha** | `# 1` |\n| [Beta](https://example.com) | ok |".into(),
            raw_text: String::new(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        };
        let plain = plain_text_for_item(&item).expect("table plain text");
        assert_eq!(plain, "Name\tInfo\nAlpha\t# 1\nBeta\tok");

        let layout = build_table_layout(
            &item.markdown,
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            false,
        )
        .expect("table layout");
        assert_eq!(layout.header_cells[0].base_offset, 0);
        assert_eq!(layout.header_cells[1].base_offset, "Name\t".len());
        assert_eq!(layout.body_rows[0][0].base_offset, "Name\tInfo\n".len());
        assert_eq!(layout.body_rows[0][1].plain, "# 1");
        assert_eq!(layout.body_rows[1][0].links.len(), 1);

        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: 42,
                offset: layout.body_rows[0][0].base_offset,
            },
            focus: TextAnchor {
                item_id: 42,
                offset: layout.body_rows[0][1].base_offset + layout.body_rows[0][1].plain.len(),
            },
        };
        assert_eq!(sel.extract_text(&[item]), "Alpha\t# 1");
    }
}
