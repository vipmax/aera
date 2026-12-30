//! Inline file attachments: URI conversion, embedded-context loading, label disambiguation,
//! and compact pill rendering for composer input, queued prompts, and sent user messages.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use smallvec::SmallVec;

use agent_client_protocol::v1::schema::{
    ContentBlock, EmbeddedResource, EmbeddedResourceResource, ResourceLink, TextResourceContents,
};
use gpui::{
    AnyElement, App, CursorStyle, ElementId, FontWeight, MouseButton, Rgba, SharedString, Window,
    div, prelude::*, px, svg,
};

use crate::agent_panel::HeaderTooltip;
use crate::theme::ChatTheme;

/// Hard size cap for embedding file text inline as an ACP `EmbeddedResource` (256 KiB).
/// Larger files automatically fall back to `ResourceLink` so agents can read them on demand.
pub const MAX_EMBEDDED_FILE_BYTES: u64 = 256 * 1024;

pub(crate) const FOLDER_PILL_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M2 4.25A1.25 1.25 0 0 1 3.25 3h3l1.35 1.5h5.15A1.25 1.25 0 0 1 14 5.75v6A1.25 1.25 0 0 1 12.75 13H3.25A1.25 1.25 0 0 1 2 11.75z"/></svg>"#;
pub(crate) const PAPERCLIP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M13.2 7.45 7.45 13.2a3.3 3.3 0 0 1-4.67-4.67l6.1-6.1a2.15 2.15 0 0 1 3.04 3.04L5.9 11.5a1.05 1.05 0 0 1-1.48-1.48l5.35-5.35"/></svg>"#;

#[derive(Clone, Debug, PartialEq)]
pub struct InlineFile {
    pub id: u64,
    pub path: Arc<Path>,
    pub name: SharedString,
    pub is_dir: bool,
    pub zoom: f32,
}

const _: () = assert!(std::mem::size_of::<InlineFile>() <= 56);

impl InlineFile {
    #[must_use]
    pub fn from_path(id: u64, path: impl AsRef<Path>, is_dir: bool) -> Self {
        let path: Arc<Path> = Arc::from(path.as_ref());
        let name = display_name_for_path(&path);
        Self {
            id,
            path,
            name,
            is_dir,
            zoom: 1.0,
        }
    }

    #[must_use]
    pub fn uri(&self) -> String {
        file_uri_from_path(&self.path, self.is_dir)
    }
}

/// Returns the short filename (or fallback path string) for a file/directory path.
#[must_use]
pub fn display_name_for_path(path: &Path) -> SharedString {
    if let Some(name) = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
    {
        return name.to_string().into();
    }
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if !trimmed.is_empty() {
        return trimmed.to_string().into();
    }
    if !raw.is_empty() {
        return raw.into_owned().into();
    }
    SharedString::new_static("file")
}

/// Converts a filesystem path into a canonical `file://` URI string.
#[must_use]
pub fn file_uri_from_path(path: &Path, is_dir: bool) -> String {
    let url = if is_dir {
        reqwest::Url::from_directory_path(path)
    } else {
        reqwest::Url::from_file_path(path)
    };
    if let Ok(url) = url {
        return url.to_string();
    }
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut out = if raw.starts_with('/') {
        format!("file://{raw}")
    } else {
        format!("file:///{raw}")
    };
    if is_dir && !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// Parses a `file://` URI (or bare absolute path) into `(PathBuf, is_dir)`.
#[must_use]
pub fn path_from_file_uri(uri: &str) -> Option<(PathBuf, bool)> {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(url) = reqwest::Url::parse(trimmed) {
        if url.scheme() != "file" {
            return None;
        }
        let is_dir = url.path().ends_with('/');
        if let Ok(path) = url.to_file_path() {
            let is_dir = is_dir || path.is_dir();
            return Some((path, is_dir));
        }
        // Fallback for non-native file URIs (e.g. POSIX URI tested on Windows or vice versa).
        let raw_path = url.path();
        if !raw_path.is_empty() {
            return Some((PathBuf::from(raw_path), is_dir));
        }
        return None;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        let is_dir = trimmed.ends_with('/') || trimmed.ends_with('\\') || path.is_dir();
        return Some((path.to_path_buf(), is_dir));
    }
    None
}

/// Returns the last `extra_parents + 1` path components joined with `/`.
fn path_suffix(path: &Path, extra_parents: usize) -> String {
    let take = extra_parents + 1;
    let mut tail: SmallVec<[&OsStr; 8]> = path
        .components()
        .rev()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s),
            _ => None,
        })
        .take(take)
        .collect();
    if tail.is_empty() {
        return display_name_for_path(path).to_string();
    }
    tail.reverse();
    let total_len: usize = tail
        .iter()
        .map(|s| s.to_string_lossy().len())
        .sum::<usize>()
        + tail.len().saturating_sub(1);
    let mut out = String::with_capacity(total_len);
    for (ix, seg) in tail.into_iter().enumerate() {
        if ix > 0 {
            out.push('/');
        }
        out.push_str(&seg.to_string_lossy());
    }
    out
}

/// Disambiguates display labels when distinct attached paths share the same filename.
/// Duplicate references to the exact same path keep the same short label.
#[must_use]
pub fn disambiguated_file_labels(items: &[(&Path, &str)]) -> Vec<SharedString> {
    if items.is_empty() {
        return Vec::new();
    }
    if items.len() == 1 {
        return vec![SharedString::from(items[0].1.to_string())];
    }

    // Fast path: check whether any basename actually collides across two distinct paths
    // before allocating HashSets or computing parent suffixes.
    let mut first_path_for_name: HashMap<&str, &Path> = HashMap::with_capacity(items.len());
    let mut has_collision = false;
    for &(path, name) in items {
        if let Some(&prev) = first_path_for_name.get(name) {
            if prev != path {
                has_collision = true;
                break;
            }
        } else {
            first_path_for_name.insert(name, path);
        }
    }
    if !has_collision {
        return items
            .iter()
            .map(|&(_, name)| SharedString::from(name.to_string()))
            .collect();
    }

    let mut base_to_paths: HashMap<&str, HashSet<&Path>> = HashMap::with_capacity(items.len());
    for &(path, name) in items {
        base_to_paths.entry(name).or_default().insert(path);
    }

    let mut distinct_labels: HashMap<&Path, String> = HashMap::with_capacity(items.len());
    for (base_name, paths) in base_to_paths {
        if paths.len() <= 1 {
            for p in paths {
                distinct_labels.insert(p, base_name.to_string());
            }
            continue;
        }
        let path_vec: Vec<&Path> = paths.into_iter().collect();
        let mut depth = 1usize;
        loop {
            let candidates: Vec<String> = path_vec.iter().map(|p| path_suffix(p, depth)).collect();
            let unique: HashSet<&str> = candidates.iter().map(String::as_str).collect();
            if unique.len() == path_vec.len() || depth >= 6 {
                for (p, label) in path_vec.into_iter().zip(candidates) {
                    distinct_labels.insert(p, label);
                }
                break;
            }
            depth += 1;
        }
    }

    items
        .iter()
        .map(|(path, name)| {
            distinct_labels
                .get(path)
                .cloned()
                .map_or_else(|| SharedString::from((*name).to_string()), Into::into)
        })
        .collect()
}

/// Reads a local text file for ACP `EmbeddedResource`, returning `None` if the path is a
/// directory, unreadable, exceeds [`MAX_EMBEDDED_FILE_BYTES`], or appears to be binary.
#[must_use]
pub fn read_embedded_file_text(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_EMBEDDED_FILE_BYTES {
        return None;
    }
    let cap = usize::try_from(meta.len()).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    file.take(MAX_EMBEDDED_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_EMBEDDED_FILE_BYTES {
        return None;
    }
    // Reject binary payloads containing NUL bytes in the leading sample.
    let sample_len = bytes.len().min(8192);
    if bytes[..sample_len].contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Converts a file attachment into an ACP [`ContentBlock`], matching Zed's capability negotiation:
/// uses `ContentBlock::Resource` (`TextResourceContents`) when the agent advertises
/// `prompt_capabilities.embedded_context` and the file is a readable UTF-8 text file within the
/// size cap, and falls back to `ContentBlock::ResourceLink` otherwise.
#[must_use]
pub fn file_to_acp_content_block(
    path: &Path,
    name: &str,
    is_dir: bool,
    supports_embedded_context: bool,
) -> ContentBlock {
    let uri = file_uri_from_path(path, is_dir);
    if supports_embedded_context
        && !is_dir
        && let Some(text) = read_embedded_file_text(path)
    {
        return ContentBlock::Resource(EmbeddedResource::new(
            EmbeddedResourceResource::TextResourceContents(TextResourceContents::new(text, uri)),
        ));
    }
    ContentBlock::ResourceLink(ResourceLink::new(name.to_string(), uri))
}

pub(crate) type FilePillClickHandler =
    Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static>;

/// Renders a compact inline file/directory pill.
///
/// When `on_open` is `Some`, left-clicking the pill opens the attachment (videos/audio in the
/// player, images in the viewer, files in the editor), while `Shift+Click` still allows text
/// selection to extend in editable inputs.
/// When `remove_btn` is `Some`, a trailing `×` button is rendered for removing the pill in the
/// composer without triggering `on_open`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_file_pill(
    id: impl Into<ElementId>,
    label: SharedString,
    icon_name: &str,
    is_dir: bool,
    tooltip_path: Option<SharedString>,
    is_selected: bool,
    theme: &ChatTheme,
    on_open: Option<FilePillClickHandler>,
    remove_btn: Option<(ElementId, FilePillClickHandler)>,
) -> gpui::Stateful<gpui::Div> {
    let icon_size = 13.0 * aera_ui::icon_scale();
    let icon_el: AnyElement = if is_dir {
        svg()
            .data(FOLDER_PILL_SVG)
            .size(px(icon_size))
            .text_color(theme.accent)
            .flex_shrink_0()
            .into_any_element()
    } else {
        aera_file_icons::render_file_icon(icon_name, icon_size, Rgba::from(theme.muted))
    };

    let bg = if is_selected {
        theme.selection_bg
    } else {
        theme.control
    };
    let hover_bg = theme.hover;
    let danger = theme.danger;
    let muted = theme.muted;
    let is_clickable = on_open.is_some();

    div()
        .id(id)
        .h(aera_ui::rem_px(22.))
        .min_w_0()
        .max_w_full()
        .pl(px(6.))
        .pr(if remove_btn.is_some() { px(3.) } else { px(7.) })
        .rounded(px(6.))
        .bg(bg)
        .cursor(if is_clickable {
            CursorStyle::PointingHand
        } else {
            CursorStyle::Arrow
        })
        .when(is_clickable && !is_selected, |d| {
            d.hover(move |s| s.bg(hover_bg))
        })
        .when_some(on_open, |d, open| {
            d.on_mouse_down(MouseButton::Left, |ev, _, cx| {
                if !ev.modifiers.shift {
                    cx.stop_propagation();
                }
            })
            .on_click(move |ev, window, cx| {
                if !ev.modifiers().shift {
                    cx.stop_propagation();
                    open(ev, window, cx);
                }
            })
        })
        .flex()
        .items_center()
        .gap(px(5.))
        .when_some(tooltip_path, |d, tip| {
            d.tooltip(move |_, cx| HeaderTooltip::new(tip.clone(), cx))
        })
        .child(icon_el)
        .child(
            div()
                .min_w_0()
                .text_size(theme.scaled_px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg)
                .whitespace_nowrap()
                .truncate()
                .child(label),
        )
        .when_some(remove_btn, |d, (rm_id, on_remove)| {
            d.child(
                div()
                    .id(rm_id)
                    .debug_selector(|| "prompt-file-rm".to_string())
                    .flex_shrink_0()
                    .w(px(16.))
                    .h(px(16.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(CursorStyle::PointingHand)
                    .text_size(px(11.))
                    .text_color(muted)
                    .hover(move |s| s.bg(hover_bg).text_color(danger))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(move |ev, window, cx| {
                        cx.stop_propagation();
                        on_remove(ev, window, cx);
                    })
                    .child("×"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_roundtrip_for_file_and_dir() {
        let dir = std::env::temp_dir().join("aera_inline_file_uri_test");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("hello world.rs");
        std::fs::write(&file, "fn main() {}\n").expect("write test file");

        let file_uri = file_uri_from_path(&file, false);
        assert!(file_uri.starts_with("file://"));
        assert!(file_uri.contains("hello%20world.rs"));
        let (parsed_file, is_dir) = path_from_file_uri(&file_uri).expect("parse file uri");
        assert_eq!(parsed_file, file);
        assert!(!is_dir);

        let dir_uri = file_uri_from_path(&dir, true);
        assert!(dir_uri.ends_with('/'));
        let (parsed_dir, is_dir) = path_from_file_uri(&dir_uri).expect("parse dir uri");
        assert_eq!(parsed_dir, dir);
        assert!(is_dir);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disambiguates_distinct_files_with_same_name_and_keeps_duplicates_short() {
        let a = Path::new("/repo/src/a/mod.rs");
        let b = Path::new("/repo/src/b/mod.rs");
        let c = Path::new("/repo/Cargo.toml");
        let labels = disambiguated_file_labels(&[
            (a, "mod.rs"),
            (a, "mod.rs"),
            (b, "mod.rs"),
            (c, "Cargo.toml"),
        ]);
        assert_eq!(labels[0].as_ref(), "a/mod.rs");
        assert_eq!(labels[1].as_ref(), "a/mod.rs");
        assert_eq!(labels[2].as_ref(), "b/mod.rs");
        assert_eq!(labels[3].as_ref(), "Cargo.toml");
    }

    #[test]
    fn file_to_acp_content_block_respects_embedded_context_and_binary_guard() {
        let dir = std::env::temp_dir().join("aera_inline_file_acp_test");
        let _ = std::fs::create_dir_all(&dir);
        let txt = dir.join("notes.txt");
        let bin = dir.join("data.bin");
        std::fs::write(&txt, "hello world").expect("write txt");
        std::fs::write(&bin, [0u8, 1, 2, 3]).expect("write bin");

        // Text file with embedded_context=true -> EmbeddedResource
        let blk = file_to_acp_content_block(&txt, "notes.txt", false, true);
        match blk {
            ContentBlock::Resource(res) => match res.resource {
                EmbeddedResourceResource::TextResourceContents(tc) => {
                    assert_eq!(tc.text, "hello world");
                    assert!(tc.uri.ends_with("notes.txt"));
                }
                other => panic!("expected text resource, got {other:?}"),
            },
            other => panic!("expected Resource, got {other:?}"),
        }

        // Text file with embedded_context=false -> ResourceLink
        let blk = file_to_acp_content_block(&txt, "notes.txt", false, false);
        match blk {
            ContentBlock::ResourceLink(link) => {
                assert_eq!(link.name, "notes.txt");
                assert!(link.uri.ends_with("notes.txt"));
            }
            other => panic!("expected ResourceLink, got {other:?}"),
        }

        // Binary file even with embedded_context=true -> ResourceLink
        let blk = file_to_acp_content_block(&bin, "data.bin", false, true);
        assert!(matches!(blk, ContentBlock::ResourceLink(_)));

        // Directory even with embedded_context=true -> ResourceLink
        let blk = file_to_acp_content_block(&dir, "aera_inline_file_acp_test", true, true);
        assert!(matches!(blk, ContentBlock::ResourceLink(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
