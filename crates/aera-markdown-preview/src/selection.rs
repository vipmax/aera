use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, DispatchPhase, Element, ElementId, GlobalElementId, Hsla, InspectorElementId,
    LayoutId, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, StyledText,
    TextLayout, Window, fill, point, px,
};

use crate::parser::MdLink;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub block_id: usize,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: TextPos,
    pub head: TextPos,
}

impl TextSelection {
    pub fn ordered(self) -> (TextPos, TextPos) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    pub fn range_for_block(self, block_id: usize, block_len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        if start == end || block_id < start.block_id || block_id > end.block_id {
            return None;
        }
        let s = if block_id == start.block_id {
            start.offset.min(block_len)
        } else {
            0
        };
        let e = if block_id == end.block_id {
            end.offset.min(block_len)
        } else {
            block_len
        };
        if s < e { Some(s..e) } else { None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub block_id: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone)]
pub struct TextBlockRecord {
    pub block_id: usize,
    pub plain: SharedString,
    pub bounds: Bounds<Pixels>,
    pub layout: TextLayout,
    pub links: Vec<MdLink>,
}

impl std::fmt::Debug for TextBlockRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextBlockRecord")
            .field("block_id", &self.block_id)
            .field("bounds", &self.bounds)
            .field("links", &self.links)
            .finish_non_exhaustive()
    }
}

pub type TextBlockRegistry = Rc<RefCell<Vec<TextBlockRecord>>>;
pub type HeadingBoundsRegistry = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;
type MouseMoveCallback = Box<dyn FnMut(&MouseMoveEvent, &mut Window, &mut App) + 'static>;
type MouseUpCallback = Box<dyn FnMut(&MouseUpEvent, &mut Window, &mut App) + 'static>;

/// Resets per-frame prepaint registries and attaches global drag/release listeners.
pub struct FrameSetupElement {
    blocks: TextBlockRegistry,
    headings: HeadingBoundsRegistry,
    on_move: Option<MouseMoveCallback>,
    on_up: Option<MouseUpCallback>,
}

impl std::fmt::Debug for FrameSetupElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameSetupElement").finish_non_exhaustive()
    }
}

impl FrameSetupElement {
    pub fn new(
        blocks: TextBlockRegistry,
        headings: HeadingBoundsRegistry,
        on_move: impl FnMut(&MouseMoveEvent, &mut Window, &mut App) + 'static,
        on_up: impl FnMut(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            blocks,
            headings,
            on_move: Some(Box::new(on_move)),
            on_up: Some(Box::new(on_up)),
        }
    }
}

impl Element for FrameSetupElement {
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
        (): &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) {
        self.blocks.borrow_mut().clear();
        self.headings.borrow_mut().clear();
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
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

/// Wraps a heading element to record its painted bounds under its anchor slug.
pub struct TrackHeadingSlug<E> {
    inner: E,
    slug: String,
    registry: HeadingBoundsRegistry,
}

impl<E> std::fmt::Debug for TrackHeadingSlug<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackHeadingSlug")
            .field("slug", &self.slug)
            .finish_non_exhaustive()
    }
}

impl<E> TrackHeadingSlug<E> {
    pub fn new(slug: String, registry: HeadingBoundsRegistry, inner: E) -> Self {
        Self {
            inner,
            slug,
            registry,
        }
    }
}

impl<E: Element> Element for TrackHeadingSlug<E> {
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
        if !self.slug.is_empty() {
            self.registry.borrow_mut().insert(self.slug.clone(), bounds);
        }
        self.inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx)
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

/// Renders a `StyledText` block while registering its `TextLayout` for selection,
/// search highlighting, inline quote highlights, and link hit-testing.
pub struct SelectableRichText {
    inner: StyledText,
    block_id: usize,
    plain: SharedString,
    links: Vec<MdLink>,
    selection_range: Option<Range<usize>>,
    selection_bg: Hsla,
    quote_ranges: Vec<Range<usize>>,
    quote_bg: Hsla,
    quote_underline: Hsla,
    search_matches: Vec<(Range<usize>, bool)>,
    search_bg: Hsla,
    search_active_bg: Hsla,
    registry: TextBlockRegistry,
}

impl std::fmt::Debug for SelectableRichText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectableRichText")
            .field("block_id", &self.block_id)
            .finish_non_exhaustive()
    }
}

impl SelectableRichText {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        inner: StyledText,
        block_id: usize,
        plain: SharedString,
        links: Vec<MdLink>,
        selection_range: Option<Range<usize>>,
        selection_bg: Hsla,
        search_matches: Vec<(Range<usize>, bool)>,
        search_bg: Hsla,
        search_active_bg: Hsla,
        registry: TextBlockRegistry,
    ) -> Self {
        Self {
            inner,
            block_id,
            plain,
            links,
            selection_range,
            selection_bg,
            quote_ranges: Vec::new(),
            quote_bg: gpui::transparent_black(),
            quote_underline: gpui::transparent_black(),
            search_matches,
            search_bg,
            search_active_bg,
            registry,
        }
    }

    #[must_use]
    pub fn with_quote_ranges(
        mut self,
        quote_ranges: Vec<Range<usize>>,
        quote_bg: Hsla,
        quote_underline: Hsla,
    ) -> Self {
        self.quote_ranges = quote_ranges;
        self.quote_bg = quote_bg;
        self.quote_underline = quote_underline;
        self
    }
}

fn paint_text_range(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    range: &Range<usize>,
    bg: Hsla,
    underline: Option<Hsla>,
    window: &mut Window,
) {
    let line_height = layout.line_height();
    let mut cur_y = bounds.top();
    let mut line_start = 0usize;

    for line in layout.line_layouts() {
        let line_len = line.len();
        let line_end = line_start + line_len;
        let line_sz = line.size(line_height);

        if line_len == 0 && range.start <= line_start && range.end > line_end {
            window.paint_quad(fill(
                Bounds::from_corners(
                    point(bounds.left(), cur_y),
                    point(bounds.left() + px(6.0), cur_y + line_height),
                ),
                bg,
            ));
            if let Some(ul) = underline {
                window.paint_quad(fill(
                    Bounds::from_corners(
                        point(bounds.left(), cur_y + line_height - px(1.5)),
                        point(bounds.left() + px(6.0), cur_y + line_height),
                    ),
                    ul,
                ));
            }
        } else if range.start < line_end && range.end > line_start {
            let s0 = range.start.max(line_start) - line_start;
            let s1 = range.end.min(line_end) - line_start;
            let mut vis_start = 0usize;
            let mut vis_y = cur_y;

            let boundary_indices = line.wrap_boundaries.iter().filter_map(|wb| {
                line.unwrapped_layout
                    .runs
                    .get(wb.run_ix)
                    .and_then(|run| run.glyphs.get(wb.glyph_ix))
                    .map(|glyph| glyph.index)
            });

            for vis_end in boundary_indices.chain(std::iter::once(line_len)) {
                let vis_end = vis_end.clamp(vis_start, line_len);
                if s0 < vis_end && s1 > vis_start {
                    let cs = s0.max(vis_start);
                    let ce = s1.min(vis_end);
                    let vis_start_x = line.unwrapped_layout.x_for_index(vis_start);
                    let x0 = line.unwrapped_layout.x_for_index(cs) - vis_start_x;
                    let x1 = line.unwrapped_layout.x_for_index(ce) - vis_start_x;
                    if x1 > x0 {
                        window.paint_quad(fill(
                            Bounds::from_corners(
                                point(bounds.left() + x0, vis_y),
                                point(bounds.left() + x1, vis_y + line_height),
                            ),
                            bg,
                        ));
                        if let Some(ul) = underline {
                            window.paint_quad(fill(
                                Bounds::from_corners(
                                    point(bounds.left() + x0, vis_y + line_height - px(1.5)),
                                    point(bounds.left() + x1, vis_y + line_height),
                                ),
                                ul,
                            ));
                        }
                    }
                }
                vis_start = vis_end;
                vis_y += line_height;
            }
        }

        cur_y += line_sz.height;
        line_start = line_end + 1;
    }
}

impl Element for SelectableRichText {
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
        self.registry.borrow_mut().push(TextBlockRecord {
            block_id: self.block_id,
            plain: self.plain.clone(),
            bounds,
            layout: self.inner.layout().clone(),
            links: std::mem::take(&mut self.links),
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.inner.layout();
        // Paint run backgrounds (e.g. inline code pills) first, then search and selection
        // highlights, and finally foreground glyphs/decorations so highlights stay visible
        // inside inline code without dimming foreground text.
        let _ = layout.paint_background(window, cx);
        for (range, is_active) in &self.search_matches {
            let s = range.start.min(self.plain.len());
            let e = range.end.min(self.plain.len());
            if s < e {
                let bg = if *is_active {
                    self.search_active_bg
                } else {
                    self.search_bg
                };
                paint_text_range(layout, bounds, &(s..e), bg, None, window);
            }
        }
        for qr in &self.quote_ranges {
            let s = qr.start.min(self.plain.len());
            let e = qr.end.min(self.plain.len());
            if s < e {
                paint_text_range(
                    layout,
                    bounds,
                    &(s..e),
                    self.quote_bg,
                    Some(self.quote_underline),
                    window,
                );
            }
        }
        if let Some(sel) = self.selection_range.as_ref().filter(|r| !r.is_empty()) {
            let s = sel.start.min(self.plain.len());
            let e = sel.end.min(self.plain.len());
            if s < e {
                paint_text_range(layout, bounds, &(s..e), self.selection_bg, None, window);
            }
        }
        let _ = layout.paint_foreground(window, cx);
    }
}

pub use aera_text::{clamp_char_boundary, word_range_at};

pub fn hit_test_direct(blocks: &[TextBlockRecord], pos: Point<Pixels>) -> Option<TextPos> {
    let mut sorted: Vec<&TextBlockRecord> = blocks.iter().collect();
    sorted.sort_by_key(|b| b.block_id);
    for blk in sorted {
        if blk.bounds.contains(&pos)
            && let Ok(idx) = blk.layout.index_for_position(pos)
        {
            return Some(TextPos {
                block_id: blk.block_id,
                offset: clamp_char_boundary(&blk.plain, idx),
            });
        }
    }
    None
}

pub fn hit_test_link(blocks: &[TextBlockRecord], pos: Point<Pixels>) -> Option<String> {
    for blk in blocks {
        if blk.bounds.contains(&pos)
            && !blk.links.is_empty()
            && let Ok(idx) = blk.layout.index_for_position(pos)
            && let Some(link) = blk
                .links
                .iter()
                .find(|l| idx >= l.range.start && idx < l.range.end)
        {
            return Some(link.url.clone());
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
        px(0.0)
    }
}

fn closest_index_in_layout(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    pos: Point<Pixels>,
) -> usize {
    if pos.y < bounds.top() {
        return 0;
    }
    let line_height = layout.line_height();
    let mut line_origin = bounds.origin;
    let mut line_start_ix = 0usize;

    for line in layout.line_layouts() {
        let line_height_total = line.size(line_height).height;
        let line_bottom = line_origin.y + line_height_total;
        if pos.y > line_bottom {
            line_origin.y = line_bottom;
            line_start_ix += line.len() + 1;
        } else {
            let max_local_y = px((f32::from(line_height_total) - 0.01).max(0.0));
            let local_y = (pos.y - line_origin.y).clamp(px(0.0), max_local_y);
            let pos_in_line = point(pos.x - line_origin.x, local_y);
            return match line.closest_index_for_position(pos_in_line, line_height) {
                Ok(ix) | Err(ix) => line_start_ix + ix,
            };
        }
    }

    line_start_ix.saturating_sub(1)
}

pub fn hit_test_blocks(blocks: &[TextBlockRecord], pos: Point<Pixels>) -> Option<TextPos> {
    if blocks.is_empty() {
        return None;
    }
    let mut sorted: Vec<&TextBlockRecord> = blocks.iter().collect();
    sorted.sort_by_key(|b| b.block_id);

    for blk in &sorted {
        if blk.bounds.contains(&pos) {
            let idx = closest_index_in_layout(&blk.layout, blk.bounds, pos);
            return Some(TextPos {
                block_id: blk.block_id,
                offset: clamp_char_boundary(&blk.plain, idx),
            });
        }
    }

    let mut y_match: Option<(&TextBlockRecord, Pixels)> = None;
    for &blk in &sorted {
        if pos.y >= blk.bounds.top() && pos.y <= blk.bounds.bottom() {
            let dx = horizontal_distance(blk.bounds, pos.x);
            if y_match.is_none_or(|(_, best_dx)| dx < best_dx) {
                y_match = Some((blk, dx));
            }
        }
    }
    if let Some((blk, _)) = y_match {
        let idx = closest_index_in_layout(&blk.layout, blk.bounds, pos);
        return Some(TextPos {
            block_id: blk.block_id,
            offset: clamp_char_boundary(&blk.plain, idx),
        });
    }

    if let Some(&first_after) = sorted.iter().find(|blk| pos.y < blk.bounds.top()) {
        return Some(TextPos {
            block_id: first_after.block_id,
            offset: 0,
        });
    }

    let last = sorted.last()?;
    Some(TextPos {
        block_id: last.block_id,
        offset: last.plain.len(),
    })
}

pub fn extract_selected_text(blocks: &[(usize, String)], selection: TextSelection) -> String {
    let mut out = Vec::new();
    for (block_id, text) in blocks {
        if let Some(range) = selection.range_for_block(*block_id, text.len()) {
            let s = clamp_char_boundary(text, range.start);
            let e = clamp_char_boundary(text, range.end);
            if s < e {
                out.push(&text[s..e]);
            }
        }
    }
    out.join("\n")
}

/// Case-insensitive substring search across linear plain-text blocks.
pub fn find_matches_in_blocks(blocks: &[(usize, String)], query: &str) -> Vec<SearchMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let query_lower = trimmed.to_lowercase();
    let query_chars: Vec<char> = if query_lower.is_ascii() {
        Vec::new()
    } else {
        query_lower.chars().collect()
    };
    let mut matches = Vec::new();
    for (block_id, text) in blocks {
        aera_text::find_case_insensitive_ranges(text, &query_lower, &query_chars, |range| {
            matches.push(SearchMatch {
                block_id: *block_id,
                start: range.start,
                end: range.end,
            });
        });
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_selected_text_handles_cross_block_reverse() {
        let blocks = vec![
            (0, "First block".to_string()),
            (1, "Second block".to_string()),
            (2, "Third block".to_string()),
        ];
        let sel = TextSelection {
            anchor: TextPos {
                block_id: 2,
                offset: 5,
            },
            head: TextPos {
                block_id: 0,
                offset: 6,
            },
        };
        assert_eq!(
            extract_selected_text(&blocks, sel),
            "block\nSecond block\nThird"
        );
    }

    #[test]
    fn find_matches_in_blocks_finds_case_insensitive_hits() {
        let blocks = vec![
            (0, "Hello Markdown".to_string()),
            (1, "markdown preview".to_string()),
        ];
        let hits = find_matches_in_blocks(&blocks, "markdown");
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0],
            SearchMatch {
                block_id: 0,
                start: 6,
                end: 14,
            }
        );
        assert_eq!(
            hits[1],
            SearchMatch {
                block_id: 1,
                start: 0,
                end: 8,
            }
        );
    }
}
