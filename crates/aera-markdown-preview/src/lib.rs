//! Reusable GPUI Markdown preview component with CommonMark/GFM parsing,
//! syntax-highlighted code blocks, tables, images, anchor navigation,
//! cross-block text selection, and in-document search.

pub mod parser;
pub mod selection;
pub mod theme;
pub mod view;

pub use parser::{
    MdAlertKind, MdAlignment, MdBlock, MdLink, MdListItem, ParsedDocument, RichText, StyledSpan,
    generate_heading_slug, is_markdown_path, parse_markdown,
};
pub use theme::MarkdownPreviewTheme;
pub use view::{
    ClearSelection, CopySelection, Find, FindNext, FindPrev, MarkdownPreviewEvent,
    MarkdownPreviewView, SelectAll, init,
};
