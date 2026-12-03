use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, HighlightStyle, Hsla, InspectorElementId,
    LayoutId, Pixels, Point, SharedString, StyledText, TextLayout, Window, fill, point, px,
};

use crate::chat_search::ChatSearchResults;
use crate::markdown::{MarkdownLink, build_table_layout, parse_markdown_inline_plain};
use crate::model::{BlockKind, ChatBlockItem};
use crate::theme::ChatTheme;

pub type HighlightRun = (Range<usize>, HighlightStyle);
pub type SharedHighlights = Rc<[HighlightRun]>;
pub type SharedLinks = Rc<[MarkdownLink]>;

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

#[derive(Clone)]
pub struct RenderedTextBlock {
    pub item_id: u64,
    pub idx: usize,
    pub base_offset: usize,
    pub plain: SharedString,
    pub bounds: Bounds<Pixels>,
    pub layout: TextLayout,
    pub links: SharedLinks,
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

pub struct SelectableText {
    inner: StyledText,
    item_id: u64,
    item_idx: usize,
    base_offset: usize,
    plain: SharedString,
    links: SharedLinks,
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
        links: SharedLinks,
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

/// Iterates visual-line background rects for `sel` using `layout`'s already-shaped
/// `wrap_boundaries`, avoiding GPUI's `position_for_index` wrap-boundary ambiguity
/// (which maps the first byte of a wrapped line onto the end of the previous visual line).
pub(crate) fn for_each_text_range_rect(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    mut emit: impl FnMut(Bounds<Pixels>),
) {
    let line_height = layout.line_height();
    let mut cur_y = bounds.top();
    let mut line_start = 0usize;

    for line in layout.line_layouts() {
        let line_len = line.len();
        let line_end = line_start + line_len;
        let line_sz = line.size(line_height);

        if line_len == 0 && sel.start <= line_start && sel.end > line_end {
            emit(Bounds::from_corners(
                point(bounds.left(), cur_y),
                point(bounds.left() + px(6.0), cur_y + line_height),
            ));
        } else if sel.start < line_end && sel.end > line_start {
            let s0 = sel.start.max(line_start) - line_start;
            let s1 = sel.end.min(line_end) - line_start;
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
                        emit(Bounds::from_corners(
                            point(bounds.left() + x0, vis_y),
                            point(bounds.left() + x1, vis_y + line_height),
                        ));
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

/// Paints background quads behind `StyledText` using its already-shaped
/// `TextLayout` so highlight boundaries never split `TextRun`s or alter line wrapping.
fn paint_text_range(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    bg: Hsla,
    window: &mut Window,
) {
    for_each_text_range_rect(layout, bounds, sel, |rect| {
        window.paint_quad(fill(rect, bg));
    });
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
            links: Rc::clone(&self.links),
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
            paint_text_range(self.inner.layout(), bounds, sel, theme.selection_bg, window);
        }
    }
}

pub(crate) fn table_plain_text(markdown: &str, allow_incomplete_links: bool) -> String {
    let defaults = ChatTheme::vesper();
    if let Some(layout) = build_table_layout(
        markdown,
        gpui::black(),
        gpui::black(),
        gpui::black(),
        defaults.info,
        defaults.success,
        None,
        allow_incomplete_links,
    ) {
        layout.plain_text
    } else {
        parse_markdown_inline_plain(markdown, allow_incomplete_links).into_owned()
    }
}

pub fn plain_text_for_item(item: &ChatBlockItem) -> Option<String> {
    match item.kind() {
        BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
            Some(parse_markdown_inline_plain(item.markdown(), false).into_owned())
        }
        BlockKind::Quote => {
            if let Some(focused) = crate::quote::extract_focused_quote(item.raw_text()) {
                Some(focused.context_text)
            } else {
                Some(parse_markdown_inline_plain(item.markdown(), false).into_owned())
            }
        }
        BlockKind::Code => Some(item.raw_text().to_string()),
        BlockKind::Table => Some(table_plain_text(item.markdown(), false)),
        _ => None,
    }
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

    /// Resolves selection indices in O(1) when the cached `(anchor_id, anchor_ix, focus_id, focus_ix)`
    /// hint still matches `items`, falling back to a reverse scan from the visible tail.
    pub fn resolve_with_hint(
        &self,
        items: &[ChatBlockItem],
        hint: Option<(u64, usize, u64, usize)>,
    ) -> Option<(ResolvedSelection, (u64, usize, u64, usize))> {
        let mut a_ix = hint.and_then(|(aid, aix, _, _)| {
            (aid == self.anchor.item_id
                && items.get(aix).is_some_and(|b| b.id == self.anchor.item_id))
            .then_some(aix)
        });
        let mut f_ix = hint.and_then(|(_, _, fid, fix)| {
            (fid == self.focus.item_id
                && items.get(fix).is_some_and(|b| b.id == self.focus.item_id))
            .then_some(fix)
        });
        if a_ix.is_none() || f_ix.is_none() {
            for (ix, item) in items.iter().enumerate().rev() {
                if a_ix.is_none() && item.id == self.anchor.item_id {
                    a_ix = Some(ix);
                }
                if f_ix.is_none() && item.id == self.focus.item_id {
                    f_ix = Some(ix);
                }
                if a_ix.is_some() && f_ix.is_some() {
                    break;
                }
            }
        }
        let (a_ix, f_ix) = (a_ix?, f_ix?);
        let next_hint = (self.anchor.item_id, a_ix, self.focus.item_id, f_ix);
        let resolved = if (a_ix, self.anchor.offset) <= (f_ix, self.focus.offset) {
            ResolvedSelection {
                start_ix: a_ix,
                end_ix: f_ix,
                start_offset: self.anchor.offset,
                end_offset: self.focus.offset,
            }
        } else {
            ResolvedSelection {
                start_ix: f_ix,
                end_ix: a_ix,
                start_offset: self.focus.offset,
                end_offset: self.anchor.offset,
            }
        };
        Some((resolved, next_hint))
    }

    /// Returns `(has_any_text, has_non_whitespace_text)` without joining or retaining strings.
    pub fn text_flags(&self, items: &[ChatBlockItem]) -> (bool, bool) {
        let Some((start_ix, end_ix, start, end)) = self.ordered(items) else {
            return (false, false);
        };
        let mut has_any = false;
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
                has_any = true;
                if !plain[s..e].trim().is_empty() {
                    return (true, true);
                }
            }
        }
        (has_any, false)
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
}

pub use aera_text::{clamp_char_boundary, word_range_at};

fn hit_test_direct_ordered<'a>(
    blocks: impl Iterator<Item = &'a RenderedTextBlock>,
    pos: Point<Pixels>,
) -> Option<TextAnchor> {
    for blk in blocks {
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

/// Strict hit-test for double/triple clicks: only matches when `pos` lands
/// directly on a text block's rendered text, never falling back to a neighboring block.
pub fn hit_test_direct(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<TextAnchor> {
    if blocks.is_sorted_by_key(|b| (b.idx, b.base_offset)) {
        return hit_test_direct_ordered(blocks.iter(), pos);
    }
    let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.idx, b.base_offset));
    hit_test_direct_ordered(sorted.into_iter(), pos)
}

pub fn hit_test_link(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<String> {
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
        px(0.)
    }
}

fn hit_test_blocks_ordered<'a>(
    blocks: impl DoubleEndedIterator<Item = &'a RenderedTextBlock> + Clone,
    pos: Point<Pixels>,
) -> Option<TextAnchor> {
    // Exact 2D containment (handles multi-column table cells sharing a Y band)
    for blk in blocks.clone() {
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
    for blk in blocks.clone() {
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
    if let Some(first_after) = blocks.clone().find(|blk| pos.y < blk.bounds.top()) {
        let mut best = first_after;
        let mut best_dx = horizontal_distance(first_after.bounds, pos.x);
        for blk in blocks.clone() {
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
    let last = blocks.last()?;
    Some(TextAnchor {
        item_id: last.item_id,
        offset: last.base_offset + last.plain.len(),
    })
}

pub fn hit_test_blocks(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<TextAnchor> {
    if blocks.is_empty() {
        return None;
    }
    if blocks.is_sorted_by_key(|b| (b.idx, b.base_offset)) {
        return hit_test_blocks_ordered(blocks.iter(), pos);
    }
    let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.idx, b.base_offset));
    hit_test_blocks_ordered(sorted.iter().copied(), pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChatSessionModel;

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
        assert_ne!(extracted, "");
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
    fn table_plain_text_and_offsets_produce_clean_tsv_and_selection() {
        use crate::model::{AuthorRole, ChatBlockItem, TextKind};

        let item = ChatBlockItem::text(
            42,
            1,
            AuthorRole::Agent,
            TextKind::Table,
            "| Name | Info |\n|---|---|\n| **Alpha** | `# 1` |\n| [Beta](https://example.com) | ok |",
            None,
        )
        .with_turn_bounds(true, true);
        let plain = plain_text_for_item(&item).expect("table plain text");
        assert_eq!(plain, "Name\tInfo\nAlpha\t# 1\nBeta\tok");

        let layout = build_table_layout(
            item.markdown(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            None,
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

    #[test]
    fn resolve_with_hint_uses_cached_indices_and_recovers_after_splice() {
        let mut items = vec![
            ChatBlockItem::text(
                10,
                1,
                crate::model::AuthorRole::User,
                crate::model::TextKind::Paragraph,
                "aaa",
                None,
            ),
            ChatBlockItem::text(
                20,
                1,
                crate::model::AuthorRole::Agent,
                crate::model::TextKind::Paragraph,
                "bbb",
                None,
            ),
            ChatBlockItem::text(
                30,
                2,
                crate::model::AuthorRole::Agent,
                crate::model::TextKind::Paragraph,
                "ccc",
                None,
            ),
        ];
        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: 30,
                offset: 2,
            },
            focus: TextAnchor {
                item_id: 20,
                offset: 1,
            },
        };
        let (r1, hint1) = sel.resolve_with_hint(&items, None).expect("resolve");
        assert_eq!(
            (r1.start_ix, r1.end_ix, r1.start_offset, r1.end_offset),
            (1, 2, 1, 2)
        );
        assert_eq!(hint1, (30, 2, 20, 1));

        // Reuse hint directly.
        let (r2, hint2) = sel
            .resolve_with_hint(&items, Some(hint1))
            .expect("cached resolve");
        assert_eq!((r2.start_ix, r2.end_ix), (1, 2));
        assert_eq!(hint2, hint1);

        // Insert a new item before index 1 so cached indices become stale.
        items.insert(
            0,
            ChatBlockItem::text(
                5,
                0,
                crate::model::AuthorRole::User,
                crate::model::TextKind::Paragraph,
                "zzz",
                None,
            ),
        );
        let (r3, hint3) = sel
            .resolve_with_hint(&items, Some(hint2))
            .expect("recovered resolve");
        assert_eq!(
            (r3.start_ix, r3.end_ix, r3.start_offset, r3.end_offset),
            (2, 3, 1, 2)
        );
        assert_eq!(hint3, (30, 3, 20, 2));
    }

    #[test]
    fn text_flags_distinguish_empty_whitespace_and_content() {
        let items = vec![ChatBlockItem::text(
            1,
            0,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "   hello",
            None,
        )];
        let empty = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 2,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 2,
            },
        };
        assert_eq!(empty.text_flags(&items), (false, false));

        let ws_only = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 0,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 3,
            },
        };
        assert_eq!(ws_only.text_flags(&items), (true, false));

        let with_text = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 0,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 8,
            },
        };
        assert_eq!(with_text.text_flags(&items), (true, true));
    }
}
