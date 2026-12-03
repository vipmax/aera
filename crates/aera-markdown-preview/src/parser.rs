use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, CowStr, Event, HeadingLevel, MetadataBlockKind,
    Options, Parser, Tag, TagEnd,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub use aera_text::is_markdown_path;

/// Generates a GitHub-style heading anchor slug from heading plain text.
pub fn generate_heading_slug(text: &str) -> String {
    let mut slug = String::with_capacity(text.len());
    for ch in text.trim().chars() {
        for lc in ch.to_lowercase() {
            if lc.is_alphanumeric() || lc == '-' || lc == '_' {
                slug.push(lc);
            } else if lc == ' ' || lc == '\t' {
                slug.push('-');
            }
        }
    }
    slug
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdAlignment {
    None,
    Left,
    Center,
    Right,
}

impl From<Alignment> for MdAlignment {
    fn from(value: Alignment) -> Self {
        match value {
            Alignment::None => Self::None,
            Alignment::Left => Self::Left,
            Alignment::Center => Self::Center,
            Alignment::Right => Self::Right,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdAlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl MdAlertKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Tip => "Tip",
            Self::Important => "Important",
            Self::Warning => "Warning",
            Self::Caution => "Caution",
        }
    }
}

impl From<BlockQuoteKind> for MdAlertKind {
    fn from(value: BlockQuoteKind) -> Self {
        match value {
            BlockQuoteKind::Note => Self::Note,
            BlockQuoteKind::Tip => Self::Tip,
            BlockQuoteKind::Important => Self::Important,
            BlockQuoteKind::Warning => Self::Warning,
            BlockQuoteKind::Caution => Self::Caution,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdLink {
    pub range: Range<usize>,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledSpan {
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link_url: Option<String>,
    pub footnote_ref: bool,
    pub superscript: bool,
    pub subscript: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RichText {
    pub plain: String,
    pub spans: Vec<StyledSpan>,
    pub links: Vec<MdLink>,
}

impl RichText {
    pub fn is_empty(&self) -> bool {
        self.plain.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdImage {
    pub alt: String,
    pub url: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<MdBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        level: u8,
        slug: String,
        text: RichText,
        source_range: Range<usize>,
    },
    Paragraph {
        text: RichText,
        source_range: Range<usize>,
    },
    Images {
        images: Vec<MdImage>,
        source_range: Range<usize>,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<MdListItem>,
        source_range: Range<usize>,
    },
    BlockQuote {
        alert: Option<MdAlertKind>,
        blocks: Vec<MdBlock>,
        source_range: Range<usize>,
    },
    CodeBlock {
        language: String,
        info: String,
        code: String,
        fence_closed: bool,
        source_range: Range<usize>,
    },
    Table {
        alignments: Vec<MdAlignment>,
        headers: Vec<RichText>,
        rows: Vec<Vec<RichText>>,
        source_range: Range<usize>,
    },
    ThematicBreak,
    MetadataBlock {
        delimiter: &'static str,
        content: String,
        source_range: Range<usize>,
    },
    HtmlBlock {
        raw: String,
        source_range: Range<usize>,
    },
    FootnoteDefinition {
        label: String,
        blocks: Vec<MdBlock>,
        source_range: Range<usize>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedDocument {
    pub blocks: Vec<MdBlock>,
    pub footnotes: Vec<MdBlock>,
    pub heading_slugs: HashSet<String>,
}

#[derive(Clone, Debug, Default)]
struct StyleFrame {
    bold: bool,
    italic: bool,
    strikethrough: bool,
    superscript: bool,
    subscript: bool,
    link_url: Option<String>,
}

#[derive(Default)]
struct RichTextBuilder {
    plain: String,
    spans: Vec<StyledSpan>,
    links: Vec<MdLink>,
    stack: Vec<StyleFrame>,
    pending_images: Vec<MdImage>,
    has_non_image_content: bool,
}

impl RichTextBuilder {
    fn current_style(&self) -> StyleFrame {
        let mut frame = StyleFrame::default();
        for s in &self.stack {
            frame.bold |= s.bold;
            frame.italic |= s.italic;
            frame.strikethrough |= s.strikethrough;
            frame.superscript |= s.superscript;
            frame.subscript |= s.subscript;
            if s.link_url.is_some() {
                frame.link_url.clone_from(&s.link_url);
            }
        }
        frame
    }

    fn push_text(&mut self, text: &str, code: bool, footnote_ref: bool) {
        if text.is_empty() {
            return;
        }
        if !text.trim().is_empty() {
            self.has_non_image_content = true;
        }
        let start = self.plain.len();
        self.plain.push_str(text);
        let end = self.plain.len();
        let style = self.current_style();
        if let Some(ref url) = style.link_url {
            if let Some(last) = self.links.last_mut()
                && last.url == *url
                && last.range.end == start
            {
                last.range.end = end;
            } else {
                self.links.push(MdLink {
                    range: start..end,
                    url: url.clone(),
                });
            }
        }
        let span = StyledSpan {
            range: start..end,
            bold: style.bold,
            italic: style.italic,
            strikethrough: style.strikethrough,
            code,
            link_url: style.link_url,
            footnote_ref,
            superscript: style.superscript,
            subscript: style.subscript,
        };
        if let Some(prev) = self.spans.last_mut()
            && prev.range.end == span.range.start
            && prev.bold == span.bold
            && prev.italic == span.italic
            && prev.strikethrough == span.strikethrough
            && prev.code == span.code
            && prev.link_url == span.link_url
            && prev.footnote_ref == span.footnote_ref
            && prev.superscript == span.superscript
            && prev.subscript == span.subscript
        {
            prev.range.end = span.range.end;
        } else {
            self.spans.push(span);
        }
    }

    fn finish(self) -> RichText {
        RichText {
            plain: self.plain,
            spans: self.spans,
            links: self.links,
        }
    }
}

enum Container {
    Document {
        blocks: Vec<MdBlock>,
    },
    Heading {
        level: u8,
        explicit_id: Option<String>,
        text: RichTextBuilder,
        start: usize,
    },
    Paragraph {
        text: RichTextBuilder,
        start: usize,
    },
    Image {
        url: String,
        title: String,
        alt: String,
    },
    List {
        ordered: bool,
        start_num: u64,
        items: Vec<MdListItem>,
        start: usize,
    },
    ListItem {
        checked: Option<bool>,
        blocks: Vec<MdBlock>,
        pending_inline: Option<(usize, RichTextBuilder)>,
    },
    BlockQuote {
        alert: Option<MdAlertKind>,
        blocks: Vec<MdBlock>,
        start: usize,
    },
    CodeBlock {
        language: String,
        info: String,
        code: String,
        is_fenced: bool,
        start: usize,
    },
    Table {
        alignments: Vec<MdAlignment>,
        headers: Vec<RichText>,
        rows: Vec<Vec<RichText>>,
        in_head: bool,
        current_row: Vec<RichText>,
        start: usize,
    },
    TableCell {
        text: RichTextBuilder,
    },
    MetadataBlock {
        delimiter: &'static str,
        content: String,
        start: usize,
    },
    HtmlBlock {
        raw: String,
        start: usize,
    },
    FootnoteDefinition {
        label: String,
        blocks: Vec<MdBlock>,
        start: usize,
    },
}

const PARSE_OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_FOOTNOTES)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_SMART_PUNCTUATION)
    .union(Options::ENABLE_HEADING_ATTRIBUTES)
    .union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS)
    .union(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS)
    .union(Options::ENABLE_GFM)
    .union(Options::ENABLE_SUPERSCRIPT)
    .union(Options::ENABLE_SUBSCRIPT);

fn strip_container_prefixes(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix('>') {
            line = rest;
        } else {
            return trimmed;
        }
    }
}

fn is_fenced_code_block_closed(raw: &str) -> bool {
    let first_line = raw.lines().next().unwrap_or("").trim_start();
    let Some(fence_ch) = first_line
        .bytes()
        .next()
        .filter(|&b| b == b'`' || b == b'~')
    else {
        return false;
    };
    let open_len = first_line.bytes().take_while(|&b| b == fence_ch).count();
    if open_len < 3 {
        return false;
    }
    let Some(nl_pos) = raw.find('\n') else {
        return false;
    };
    let tail = &raw[nl_pos + 1..];
    let trimmed_end = tail.trim_end_matches(['\r', '\n']);
    let last_line = match trimmed_end.rsplit_once('\n') {
        Some((_, last)) => last,
        None => trimmed_end,
    };
    let candidate = strip_container_prefixes(last_line).trim_end();
    candidate.len() >= open_len && candidate.bytes().all(|b| b == fence_ch)
}

fn heading_level_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn push_block_to_parent(stack: &mut [Container], block: MdBlock) {
    for parent in stack.iter_mut().rev() {
        match parent {
            Container::Document { blocks }
            | Container::ListItem { blocks, .. }
            | Container::BlockQuote { blocks, .. }
            | Container::FootnoteDefinition { blocks, .. } => {
                blocks.push(block);
                return;
            }
            _ => {}
        }
    }
}

fn emit_inline_blocks(stack: &mut [Container], text: RichTextBuilder, source_range: Range<usize>) {
    if !text.has_non_image_content && !text.pending_images.is_empty() {
        push_block_to_parent(
            stack,
            MdBlock::Images {
                images: text.pending_images,
                source_range,
            },
        );
    } else {
        let images = text.pending_images.clone();
        let rt = text.finish();
        if !rt.is_empty() {
            push_block_to_parent(
                stack,
                MdBlock::Paragraph {
                    text: rt,
                    source_range: source_range.clone(),
                },
            );
        }
        if !images.is_empty() {
            push_block_to_parent(
                stack,
                MdBlock::Images {
                    images,
                    source_range,
                },
            );
        }
    }
}

fn flush_list_item_inline(stack: &mut [Container], end_offset: usize) {
    if let Some(Container::ListItem { pending_inline, .. }) = stack.last_mut()
        && let Some((start, text)) = pending_inline.take()
    {
        emit_inline_blocks(stack, text, start..end_offset);
    }
}

fn current_rich_text_mut(stack: &mut [Container], offset: usize) -> Option<&mut RichTextBuilder> {
    match stack.last_mut()? {
        Container::Heading { text, .. }
        | Container::Paragraph { text, .. }
        | Container::TableCell { text } => Some(text),
        Container::ListItem { pending_inline, .. } => {
            let (_, builder) =
                pending_inline.get_or_insert_with(|| (offset, RichTextBuilder::default()));
            Some(builder)
        }
        Container::Image { .. }
        | Container::CodeBlock { .. }
        | Container::MetadataBlock { .. }
        | Container::HtmlBlock { .. }
        | Container::List { .. }
        | Container::BlockQuote { .. }
        | Container::Table { .. }
        | Container::FootnoteDefinition { .. }
        | Container::Document { .. } => None,
    }
}

fn allocate_slug(
    raw_slug: &str,
    slug_counts: &mut HashMap<String, usize>,
    used: &mut HashSet<String>,
) -> String {
    if raw_slug.is_empty() {
        return String::new();
    }
    let count = slug_counts.entry(raw_slug.to_string()).or_insert(0);
    let mut slug = if *count == 0 {
        raw_slug.to_string()
    } else {
        format!("{raw_slug}-{count}")
    };
    *count += 1;
    while used.contains(&slug) {
        let next = *slug_counts.get(raw_slug).unwrap_or(&1);
        slug = format!("{raw_slug}-{next}");
        slug_counts.insert(raw_slug.to_string(), next + 1);
    }
    used.insert(slug.clone());
    slug
}

struct ParseState<'a> {
    src: &'a str,
    stack: Vec<Container>,
    footnotes: Vec<MdBlock>,
    slug_counts: HashMap<String, usize>,
    heading_slugs: HashSet<String>,
}

impl<'a> ParseState<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            stack: vec![Container::Document { blocks: Vec::new() }],
            footnotes: Vec::new(),
            slug_counts: HashMap::new(),
            heading_slugs: HashSet::new(),
        }
    }

    fn flush_list_item_inline(&mut self, end_offset: usize) {
        flush_list_item_inline(&mut self.stack, end_offset);
    }

    fn push_block(&mut self, block: MdBlock) {
        push_block_to_parent(&mut self.stack, block);
    }

    fn push_style(&mut self, offset: usize, frame: StyleFrame) {
        if let Some(rt) = current_rich_text_mut(&mut self.stack, offset) {
            rt.stack.push(frame);
        }
    }

    fn handle_event(&mut self, event: Event<'_>, range: Range<usize>) {
        match event {
            Event::Start(tag) => self.handle_start(tag, range),
            Event::End(tag_end) => self.handle_end(tag_end, range),
            Event::Text(text) => self.handle_text(&text, range.start),
            Event::Code(code) => {
                if let Some(Container::Image { alt, .. }) = self.stack.last_mut() {
                    alt.push_str(&code);
                } else if let Some(rt) = current_rich_text_mut(&mut self.stack, range.start) {
                    rt.push_text(&code, true, false);
                }
            }
            Event::InlineHtml(html) => self.handle_inline_html(&html, range.start),
            Event::Html(html) => {
                if let Some(Container::HtmlBlock { raw, .. }) = self.stack.last_mut() {
                    raw.push_str(&html);
                }
            }
            Event::SoftBreak => {
                if let Some(rt) = current_rich_text_mut(&mut self.stack, range.start) {
                    rt.push_text(" ", false, false);
                }
            }
            Event::HardBreak => {
                if let Some(rt) = current_rich_text_mut(&mut self.stack, range.start) {
                    rt.push_text("\n", false, false);
                }
            }
            Event::Rule => {
                self.flush_list_item_inline(range.start);
                self.push_block(MdBlock::ThematicBreak);
            }
            Event::TaskListMarker(checked) => {
                for frame in self.stack.iter_mut().rev() {
                    if let Container::ListItem {
                        checked: item_checked,
                        ..
                    } = frame
                    {
                        *item_checked = Some(checked);
                        break;
                    }
                }
            }
            Event::FootnoteReference(label) => {
                if let Some(rt) = current_rich_text_mut(&mut self.stack, range.start) {
                    rt.push_text(&format!("[{label}]"), false, true);
                }
            }
            Event::InlineMath(math) | Event::DisplayMath(math) => {
                if let Some(rt) = current_rich_text_mut(&mut self.stack, range.start) {
                    rt.push_text(&math, true, false);
                }
            }
        }
    }

    fn handle_start(&mut self, tag: Tag<'_>, range: Range<usize>) {
        match tag {
            Tag::Heading { level, id, .. } => {
                self.flush_list_item_inline(range.start);
                self.stack.push(Container::Heading {
                    level: heading_level_num(level),
                    explicit_id: id.map(CowStr::into_string),
                    text: RichTextBuilder::default(),
                    start: range.start,
                });
            }
            Tag::Paragraph => {
                self.flush_list_item_inline(range.start);
                self.stack.push(Container::Paragraph {
                    text: RichTextBuilder::default(),
                    start: range.start,
                });
            }
            Tag::BlockQuote(kind) => {
                self.flush_list_item_inline(range.start);
                self.stack.push(Container::BlockQuote {
                    alert: kind.map(MdAlertKind::from),
                    blocks: Vec::new(),
                    start: range.start,
                });
            }
            Tag::List(start_num) => {
                self.flush_list_item_inline(range.start);
                self.stack.push(Container::List {
                    ordered: start_num.is_some(),
                    start_num: start_num.unwrap_or(1),
                    items: Vec::new(),
                    start: range.start,
                });
            }
            Tag::Item => {
                self.stack.push(Container::ListItem {
                    checked: None,
                    blocks: Vec::new(),
                    pending_inline: None,
                });
            }
            Tag::CodeBlock(kind) => {
                self.flush_list_item_inline(range.start);
                let (language, info, is_fenced) = match kind {
                    CodeBlockKind::Indented => (String::new(), String::new(), false),
                    CodeBlockKind::Fenced(raw_info) => {
                        let info_trimmed = raw_info.trim();
                        let lang = info_trimmed
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .to_string();
                        (lang, info_trimmed.to_string(), true)
                    }
                };
                self.stack.push(Container::CodeBlock {
                    language,
                    info,
                    code: String::new(),
                    is_fenced,
                    start: range.start,
                });
            }
            Tag::Table(alignments) => {
                self.flush_list_item_inline(range.start);
                self.stack.push(Container::Table {
                    alignments: alignments.into_iter().map(MdAlignment::from).collect(),
                    headers: Vec::new(),
                    rows: Vec::new(),
                    in_head: false,
                    current_row: Vec::new(),
                    start: range.start,
                });
            }
            Tag::TableHead => {
                if let Some(Container::Table { in_head, .. }) = self.stack.last_mut() {
                    *in_head = true;
                }
            }
            Tag::TableRow => {
                if let Some(Container::Table { current_row, .. }) = self.stack.last_mut() {
                    current_row.clear();
                }
            }
            Tag::TableCell => {
                self.stack.push(Container::TableCell {
                    text: RichTextBuilder::default(),
                });
            }
            Tag::MetadataBlock(kind) => {
                self.flush_list_item_inline(range.start);
                let delimiter = match kind {
                    MetadataBlockKind::YamlStyle => "---",
                    MetadataBlockKind::PlusesStyle => "+++",
                };
                self.stack.push(Container::MetadataBlock {
                    delimiter,
                    content: String::new(),
                    start: range.start,
                });
            }
            Tag::HtmlBlock => {
                self.flush_list_item_inline(range.start);
                self.stack.push(Container::HtmlBlock {
                    raw: String::new(),
                    start: range.start,
                });
            }
            Tag::FootnoteDefinition(label) => {
                self.flush_list_item_inline(range.start);
                self.stack.push(Container::FootnoteDefinition {
                    label: label.into_string(),
                    blocks: Vec::new(),
                    start: range.start,
                });
            }
            Tag::Image {
                dest_url, title, ..
            } => {
                self.stack.push(Container::Image {
                    url: dest_url.into_string(),
                    title: title.into_string(),
                    alt: String::new(),
                });
            }
            Tag::Strong => self.push_style(
                range.start,
                StyleFrame {
                    bold: true,
                    ..Default::default()
                },
            ),
            Tag::Emphasis => self.push_style(
                range.start,
                StyleFrame {
                    italic: true,
                    ..Default::default()
                },
            ),
            Tag::Strikethrough => self.push_style(
                range.start,
                StyleFrame {
                    strikethrough: true,
                    ..Default::default()
                },
            ),
            Tag::Superscript => self.push_style(
                range.start,
                StyleFrame {
                    superscript: true,
                    ..Default::default()
                },
            ),
            Tag::Subscript => self.push_style(
                range.start,
                StyleFrame {
                    subscript: true,
                    ..Default::default()
                },
            ),
            Tag::Link { dest_url, .. } => self.push_style(
                range.start,
                StyleFrame {
                    link_url: Some(dest_url.into_string()),
                    ..Default::default()
                },
            ),
            Tag::DefinitionList | Tag::DefinitionListTitle | Tag::DefinitionListDefinition => {}
        }
    }

    fn handle_end(&mut self, tag_end: TagEnd, range: Range<usize>) {
        match tag_end {
            TagEnd::Heading(_) => {
                if let Some(Container::Heading {
                    level,
                    explicit_id,
                    text,
                    start,
                }) = self.stack.pop()
                {
                    let rt = text.finish();
                    let base_slug = explicit_id
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| generate_heading_slug(&rt.plain));
                    let slug =
                        allocate_slug(&base_slug, &mut self.slug_counts, &mut self.heading_slugs);
                    self.push_block(MdBlock::Heading {
                        level,
                        slug,
                        text: rt,
                        source_range: start..range.end,
                    });
                }
            }
            TagEnd::Paragraph => {
                if let Some(Container::Paragraph { text, start }) = self.stack.pop() {
                    emit_inline_blocks(&mut self.stack, text, start..range.end);
                }
            }
            TagEnd::BlockQuote(_) => {
                if let Some(Container::BlockQuote {
                    alert,
                    blocks,
                    start,
                }) = self.stack.pop()
                {
                    self.push_block(MdBlock::BlockQuote {
                        alert,
                        blocks,
                        source_range: start..range.end,
                    });
                }
            }
            TagEnd::List(_) => {
                if let Some(Container::List {
                    ordered,
                    start_num,
                    items,
                    start,
                }) = self.stack.pop()
                {
                    self.push_block(MdBlock::List {
                        ordered,
                        start: start_num,
                        items,
                        source_range: start..range.end,
                    });
                }
            }
            TagEnd::Item => {
                self.flush_list_item_inline(range.end);
                if let Some(Container::ListItem {
                    checked, blocks, ..
                }) = self.stack.pop()
                    && let Some(Container::List { items, .. }) = self.stack.last_mut()
                {
                    items.push(MdListItem { checked, blocks });
                }
            }
            TagEnd::CodeBlock => {
                if let Some(Container::CodeBlock {
                    language,
                    info,
                    mut code,
                    is_fenced,
                    start,
                }) = self.stack.pop()
                {
                    while code.ends_with('\n') || code.ends_with('\r') {
                        code.pop();
                    }
                    let fence_closed = if is_fenced {
                        self.src
                            .get(start..range.end)
                            .is_some_and(is_fenced_code_block_closed)
                    } else {
                        true
                    };
                    self.push_block(MdBlock::CodeBlock {
                        language,
                        info,
                        code,
                        fence_closed,
                        source_range: start..range.end,
                    });
                }
            }
            TagEnd::Table => {
                if let Some(Container::Table {
                    alignments,
                    headers,
                    rows,
                    start,
                    ..
                }) = self.stack.pop()
                {
                    self.push_block(MdBlock::Table {
                        alignments,
                        headers,
                        rows,
                        source_range: start..range.end,
                    });
                }
            }
            TagEnd::TableHead => {
                if let Some(Container::Table {
                    in_head,
                    headers,
                    current_row,
                    ..
                }) = self.stack.last_mut()
                {
                    *in_head = false;
                    if !current_row.is_empty() {
                        *headers = std::mem::take(current_row);
                    }
                }
            }
            TagEnd::TableRow => {
                if let Some(Container::Table {
                    in_head,
                    headers,
                    rows,
                    current_row,
                    ..
                }) = self.stack.last_mut()
                {
                    let row = std::mem::take(current_row);
                    if *in_head && headers.is_empty() {
                        *headers = row;
                    } else if !row.is_empty() {
                        rows.push(row);
                    }
                }
            }
            TagEnd::TableCell => {
                if let Some(Container::TableCell { text }) = self.stack.pop()
                    && let Some(Container::Table {
                        in_head,
                        headers,
                        current_row,
                        ..
                    }) = self.stack.last_mut()
                {
                    if *in_head {
                        headers.push(text.finish());
                    } else {
                        current_row.push(text.finish());
                    }
                }
            }
            TagEnd::MetadataBlock(_) => {
                if let Some(Container::MetadataBlock {
                    delimiter,
                    content,
                    start,
                }) = self.stack.pop()
                {
                    let trimmed = content.trim().to_string();
                    if !trimmed.is_empty() {
                        self.push_block(MdBlock::MetadataBlock {
                            delimiter,
                            content: trimmed,
                            source_range: start..range.end,
                        });
                    }
                }
            }
            TagEnd::HtmlBlock => {
                if let Some(Container::HtmlBlock { raw, start }) = self.stack.pop() {
                    let trimmed = raw.trim().to_string();
                    if !trimmed.is_empty() {
                        self.push_block(MdBlock::HtmlBlock {
                            raw: trimmed,
                            source_range: start..range.end,
                        });
                    }
                }
            }
            TagEnd::FootnoteDefinition => {
                if let Some(Container::FootnoteDefinition {
                    label,
                    blocks,
                    start,
                }) = self.stack.pop()
                {
                    self.footnotes.push(MdBlock::FootnoteDefinition {
                        label,
                        blocks,
                        source_range: start..range.end,
                    });
                }
            }
            TagEnd::Image => {
                if let Some(Container::Image { url, title, alt }) = self.stack.pop() {
                    let is_paragraph_or_item = matches!(
                        self.stack.last(),
                        Some(Container::Paragraph { .. } | Container::ListItem { .. })
                    );
                    if let Some(rt) = current_rich_text_mut(&mut self.stack, range.start) {
                        if is_paragraph_or_item {
                            rt.pending_images.push(MdImage { alt, url, title });
                        } else {
                            let label = if alt.is_empty() { url.clone() } else { alt };
                            rt.stack.push(StyleFrame {
                                link_url: Some(url),
                                ..Default::default()
                            });
                            rt.push_text(&label, false, false);
                            rt.stack.pop();
                        }
                    } else {
                        self.push_block(MdBlock::Images {
                            images: vec![MdImage { alt, url, title }],
                            source_range: range,
                        });
                    }
                }
            }
            TagEnd::Strong
            | TagEnd::Emphasis
            | TagEnd::Strikethrough
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::Link => {
                if let Some(rt) = current_rich_text_mut(&mut self.stack, range.start) {
                    rt.stack.pop();
                }
            }
            TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition => {}
        }
    }

    fn handle_text(&mut self, text: &str, offset: usize) {
        if let Some(Container::Image { alt, .. }) = self.stack.last_mut() {
            alt.push_str(text);
        } else if let Some(Container::CodeBlock { code, .. }) = self.stack.last_mut() {
            code.push_str(text);
        } else if let Some(Container::MetadataBlock { content, .. }) = self.stack.last_mut() {
            content.push_str(text);
        } else if let Some(Container::HtmlBlock { raw, .. }) = self.stack.last_mut() {
            raw.push_str(text);
        } else if let Some(rt) = current_rich_text_mut(&mut self.stack, offset) {
            rt.push_text(text, false, false);
        }
    }

    fn handle_inline_html(&mut self, html: &str, offset: usize) {
        let trimmed = html.trim();
        if trimmed.eq_ignore_ascii_case("<br>")
            || trimmed.eq_ignore_ascii_case("<br/>")
            || trimmed.eq_ignore_ascii_case("<br />")
        {
            if let Some(rt) = current_rich_text_mut(&mut self.stack, offset) {
                rt.push_text("\n", false, false);
            }
        } else if let Some(rt) = current_rich_text_mut(&mut self.stack, offset)
            && !trimmed.starts_with('<')
        {
            rt.push_text(trimmed, false, false);
        }
    }

    fn finish(mut self) -> ParsedDocument {
        let blocks = match self.stack.pop() {
            Some(Container::Document { blocks }) => blocks,
            _ => Vec::new(),
        };
        ParsedDocument {
            blocks,
            footnotes: self.footnotes,
            heading_slugs: self.heading_slugs,
        }
    }
}

/// Parses CommonMark/GFM source into blocks ready for GPUI preview rendering.
pub fn parse_markdown(src: &str) -> ParsedDocument {
    let mut state = ParseState::new(src);
    for (event, range) in Parser::new_ext(src, PARSE_OPTIONS).into_offset_iter() {
        state.handle_event(event, range);
    }
    state.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_with_unique_slugs() {
        let doc = parse_markdown("# Intro\n\n## Details\n\n## Details\n");
        assert!(doc.heading_slugs.contains("intro"));
        assert!(doc.heading_slugs.contains("details"));
        assert!(doc.heading_slugs.contains("details-1"));
        assert_eq!(doc.blocks.len(), 3);
    }

    #[test]
    fn parses_gfm_table_with_alignments() {
        let md = "| Left | Center | Right |\n| :--- | :---: | ---: |\n| a | b | c |\n";
        let doc = parse_markdown(md);
        assert_eq!(doc.blocks.len(), 1);
        match &doc.blocks[0] {
            MdBlock::Table {
                alignments,
                headers,
                rows,
                ..
            } => {
                assert_eq!(
                    alignments,
                    &[MdAlignment::Left, MdAlignment::Center, MdAlignment::Right]
                );
                assert_eq!(headers.len(), 3);
                assert_eq!(headers[0].plain, "Left");
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0][2].plain, "c");
            }
            other => panic!("expected table, got {other:?}"),
        }
    }

    #[test]
    fn parses_task_lists_and_nested_lists() {
        let md = "- [x] Done\n- [ ] Todo\n  1. Nested one\n  2. Nested two\n";
        let doc = parse_markdown(md);
        assert_eq!(doc.blocks.len(), 1);
        match &doc.blocks[0] {
            MdBlock::List { ordered, items, .. } => {
                assert!(!ordered);
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].checked, Some(true));
                assert_eq!(items[1].checked, Some(false));
                assert!(matches!(
                    &items[1].blocks[0],
                    MdBlock::Paragraph { text, .. } if text.plain == "Todo"
                ));
                assert!(
                    items[1]
                        .blocks
                        .iter()
                        .any(|b| matches!(b, MdBlock::List { ordered: true, .. }))
                );
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn parses_gfm_alerts_and_code_blocks() {
        let md = "> [!WARNING]\n> Watch out!\n\n```rust\nfn main() {}\n```\n";
        let doc = parse_markdown(md);
        assert_eq!(doc.blocks.len(), 2);
        assert!(matches!(
            &doc.blocks[0],
            MdBlock::BlockQuote {
                alert: Some(MdAlertKind::Warning),
                ..
            }
        ));
        match &doc.blocks[1] {
            MdBlock::CodeBlock {
                language,
                info,
                code,
                fence_closed,
                ..
            } => {
                assert_eq!(language, "rust");
                assert_eq!(info, "rust");
                assert_eq!(code, "fn main() {}");
                assert!(*fence_closed);
            }
            other => panic!("expected code block, got {other:?}"),
        }
    }

    #[test]
    fn parses_mermaid_fence_info_and_closed_state() {
        let closed = parse_markdown("```mermaid 150\ngraph TD\n  A-->B\n```\n");
        match &closed.blocks[0] {
            MdBlock::CodeBlock {
                language,
                info,
                fence_closed,
                ..
            } => {
                assert_eq!(language, "mermaid");
                assert_eq!(info, "mermaid 150");
                assert!(*fence_closed);
            }
            other => panic!("expected code block, got {other:?}"),
        }

        let unclosed = parse_markdown("```mermaid\ngraph TD\n  A-->B");
        match &unclosed.blocks[0] {
            MdBlock::CodeBlock {
                language,
                info,
                fence_closed,
                ..
            } => {
                assert_eq!(language, "mermaid");
                assert_eq!(info, "mermaid");
                assert!(!*fence_closed);
            }
            other => panic!("expected code block, got {other:?}"),
        }

        let quoted = parse_markdown("> ```mermaid\n> graph TD\n>   A-->B\n> ```\n");
        match &quoted.blocks[0] {
            MdBlock::BlockQuote { blocks, .. } => match &blocks[0] {
                MdBlock::CodeBlock { fence_closed, .. } => assert!(*fence_closed),
                other => panic!("expected code block, got {other:?}"),
            },
            other => panic!("expected blockquote, got {other:?}"),
        }
    }

    #[test]
    fn parses_tight_list_and_links() {
        let md = "- **Bold** [link](https://example.com) `code`";
        let doc = parse_markdown(md);
        match &doc.blocks[0] {
            MdBlock::List { items, .. } => {
                assert_eq!(items.len(), 1);
                match &items[0].blocks[0] {
                    MdBlock::Paragraph { text, .. } => {
                        assert_eq!(text.plain, "Bold link code");
                        assert_eq!(text.links.len(), 1);
                        assert_eq!(text.links[0].url, "https://example.com");
                    }
                    other => panic!("expected paragraph, got {other:?}"),
                }
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn parses_tight_list_with_image() {
        let md = "- ![thumb](./thumb.png)\n- plain\n";
        let doc = parse_markdown(md);
        match &doc.blocks[0] {
            MdBlock::List { items, .. } => {
                assert_eq!(items.len(), 2);
                assert!(matches!(
                    &items[0].blocks[0],
                    MdBlock::Images { images, .. } if images[0].alt == "thumb"
                ));
                assert!(matches!(
                    &items[1].blocks[0],
                    MdBlock::Paragraph { text, .. } if text.plain == "plain"
                ));
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn parses_standalone_image_block() {
        let md = "![diagram](./arch.png \"Arch\")\n";
        let doc = parse_markdown(md);
        match &doc.blocks[0] {
            MdBlock::Images { images, .. } => {
                assert_eq!(images.len(), 1);
                assert_eq!(images[0].alt, "diagram");
                assert_eq!(images[0].url, "./arch.png");
                assert_eq!(images[0].title, "Arch");
            }
            other => panic!("expected image block, got {other:?}"),
        }
    }
}
