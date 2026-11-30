use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels,
    Point, SharedString, StyledText, TextLayout, Window, fill, point, px,
};

use crate::chat_search::ChatSearchResults;
use crate::markdown::{MarkdownLink, build_table_layout, parse_markdown_inline};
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
            paint_text_range(self.inner.layout(), bounds, sel, theme.selection_bg, window);
        }
    }
}

pub fn plain_text_for_item(item: &ChatBlockItem) -> Option<String> {
    match item.kind {
        BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
            let (plain, _) = parse_markdown_inline(&item.markdown, gpui::black(), gpui::black());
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
                None,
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
}
