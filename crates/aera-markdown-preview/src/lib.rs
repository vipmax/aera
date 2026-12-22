//! Reusable GPUI Markdown preview component with CommonMark/GFM parsing,
//! syntax-highlighted code blocks, tables, images, anchor navigation,
//! cross-block text selection, and in-document search.

mod image_cache;
mod parser;
mod selection;
mod theme;
mod view;

pub use image_cache::{MarkdownImageCache, set_image_disk_cache_dir};

pub use parser::{
    MdAlertKind, MdAlignment, MdBlock, MdLink, MdListItem, ParsedDocument, RichText, StyledSpan,
    generate_heading_slug, is_markdown_path, parse_markdown,
};
pub use theme::MarkdownPreviewTheme;
pub use view::{
    ClearSelection, CopySelection, DismissMarkdownInlineQuoteFn, Find, FindNext, FindPrev,
    MarkdownInlineQuoteSlot, MarkdownPreviewEvent, MarkdownPreviewView,
    MarkdownQuoteHighlightRange, RenderMarkdownInlineQuoteFn, SelectAll, init,
};
