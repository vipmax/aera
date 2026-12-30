//! Host integration helpers for Markdown Preview headers, path resolution,
//! active markdown detection, and the Files tree context menu.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use aera_markdown_preview::{MarkdownPreviewView, is_markdown_path};
use aera_multibuffer::{FileDiffStatus, MultiBuffer, MultiBufferView};
use gpui::{
    Anchor, AnyElement, App, CursorStyle, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Point, StatefulInteractiveElement as _, Styled, Subscription, Task,
    Window, anchored, deferred, div, prelude::FluentBuilder as _, px,
};

use crate::icons::{Icon, render_icon};
use crate::layout::PanelId;
use crate::theme::Theme;
use crate::watcher::SingleFileWatcher;
use crate::widgets::IconButton;

pub(crate) struct ActiveMarkdownPreview {
    pub(crate) rel_path: String,
    pub(crate) full_path: PathBuf,
    pub(crate) view: Entity<MarkdownPreviewView>,
    pub(crate) _sub: Subscription,
    pub(crate) _file_watcher: Option<SingleFileWatcher>,
    pub(crate) _file_watch_task: Option<Task<()>>,
}

#[derive(Clone, Debug)]
pub(crate) struct FileContextMenuState {
    pub(crate) full_path: PathBuf,
    pub(crate) rel_path: String,
    pub(crate) is_dir: bool,
    pub(crate) is_root: bool,
    pub(crate) is_markdown: bool,
    pub(crate) is_local: bool,
    pub(crate) position: Point<Pixels>,
}

pub(crate) struct FileContextMenuCallbacks {
    pub(crate) on_dismiss: Box<dyn Fn(&mut App)>,
    pub(crate) on_open_editor: Box<dyn Fn(&Path, &str, &mut App)>,
    pub(crate) on_preview_markdown: Box<dyn Fn(&Path, &str, &mut App)>,
    pub(crate) on_new_file: Box<dyn Fn(&Path, &mut Window, &mut App)>,
    pub(crate) on_new_folder: Box<dyn Fn(&Path, &mut Window, &mut App)>,
    pub(crate) on_rename: Box<dyn Fn(&Path, bool, &mut Window, &mut App)>,
    pub(crate) on_trash: Box<dyn Fn(&Path, &mut App)>,
    pub(crate) on_open_system: Box<dyn Fn(&Path, &mut App)>,
    pub(crate) on_reveal_path: Box<dyn Fn(&Path, &mut App)>,
}

const fn reveal_in_file_manager_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Reveal in Explorer"
    } else {
        "Open in File Manager"
    }
}

const fn move_to_trash_label(is_local: bool) -> &'static str {
    if is_local && cfg!(target_os = "windows") {
        "Move to Recycle Bin"
    } else {
        "Move to Trash"
    }
}

pub(crate) fn render_file_context_menu(
    menu: &FileContextMenuState,
    theme: &'static Theme,
    callbacks: &Rc<FileContextMenuCallbacks>,
) -> AnyElement {
    let border_color = theme.gutter_foreground.alpha(0.28);
    let cb_left = Rc::clone(callbacks);
    let cb_right = Rc::clone(callbacks);
    let cb_editor = Rc::clone(callbacks);
    let cb_preview = Rc::clone(callbacks);
    let cb_new_file = Rc::clone(callbacks);
    let cb_new_folder = Rc::clone(callbacks);
    let cb_rename = Rc::clone(callbacks);
    let cb_trash = Rc::clone(callbacks);
    let cb_system = Rc::clone(callbacks);
    let cb_reveal = Rc::clone(callbacks);

    let full_for_editor = menu.full_path.clone();
    let rel_for_editor = menu.rel_path.clone();
    let full_for_preview = menu.full_path.clone();
    let rel_for_preview = menu.rel_path.clone();
    let create_parent = if menu.is_dir {
        menu.full_path.clone()
    } else {
        menu.full_path
            .parent()
            .map_or_else(|| menu.full_path.clone(), Path::to_path_buf)
    };
    let parent_for_new_file = create_parent.clone();
    let parent_for_new_folder = create_parent;
    let full_for_rename = menu.full_path.clone();
    let is_dir_for_rename = menu.is_dir;
    let full_for_trash = menu.full_path.clone();
    let full_for_system = menu.full_path.clone();
    let full_for_reveal = menu.full_path.clone();

    let show_preview = !menu.is_dir && menu.is_markdown;
    let show_open_editor = !menu.is_dir;
    let show_create = true;
    let show_rename = !menu.is_root;
    let show_open_system = !menu.is_dir && menu.is_local;
    let show_reveal = menu.is_local;
    let show_trash = !menu.is_root;

    let has_open_section = show_preview || show_open_editor;
    let has_edit_section = show_create || show_rename;
    let has_system_section = show_open_system || show_reveal;
    let show_divider_after_open = has_open_section && (has_edit_section || has_system_section);
    let show_divider_after_edit = has_edit_section && has_system_section;
    let show_divider_before_trash =
        show_trash && (has_open_section || has_edit_section || has_system_section);
    let danger_color = theme.diff_deleted_gutter;

    div()
        .id("file-context-menu-backdrop")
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
                .position(menu.position)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    div()
                        .id("file-context-menu-card")
                        .w(px(216.0))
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
                        .when(show_preview, |card| {
                            card.child(
                                div()
                                    .id("file-ctx-preview-markdown")
                                    .debug_selector(|| "file-ctx-preview-markdown".to_string())
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(aera_ui::rem_px(12.0))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .child(render_icon(Icon::Eye, 13.0, theme.accent))
                                    .child("Preview Markdown")
                                    .on_click(move |_, _, cx| {
                                        (cb_preview.on_preview_markdown)(
                                            &full_for_preview,
                                            &rel_for_preview,
                                            cx,
                                        );
                                    }),
                            )
                        })
                        .when(show_open_editor, |card| {
                            card.child(
                                div()
                                    .id("file-ctx-open-editor")
                                    .debug_selector(|| "file-ctx-open-editor".to_string())
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(aera_ui::rem_px(12.0))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .child(render_icon(Icon::Editor, 13.0, theme.gutter_foreground))
                                    .child("Open in Editor")
                                    .on_click(move |_, _, cx| {
                                        (cb_editor.on_open_editor)(
                                            &full_for_editor,
                                            &rel_for_editor,
                                            cx,
                                        );
                                    }),
                            )
                        })
                        .when(show_divider_after_open, |card| {
                            card.child(
                                div()
                                    .w_full()
                                    .h(px(1.0))
                                    .my(px(2.0))
                                    .bg(theme.gutter_foreground.alpha(0.18)),
                            )
                        })
                        .when(show_create, |card| {
                            card.child(
                                div()
                                    .id("file-ctx-new-file")
                                    .debug_selector(|| "file-ctx-new-file".to_string())
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(aera_ui::rem_px(12.0))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .child(render_icon(
                                        Icon::FilePlus,
                                        13.0,
                                        theme.gutter_foreground,
                                    ))
                                    .child("New File")
                                    .on_click(move |_, window, cx| {
                                        (cb_new_file.on_new_file)(&parent_for_new_file, window, cx);
                                    }),
                            )
                            .child(
                                div()
                                    .id("file-ctx-new-folder")
                                    .debug_selector(|| "file-ctx-new-folder".to_string())
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(aera_ui::rem_px(12.0))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .child(render_icon(
                                        Icon::FolderPlus,
                                        13.0,
                                        theme.gutter_foreground,
                                    ))
                                    .child("New Folder")
                                    .on_click(move |_, window, cx| {
                                        (cb_new_folder.on_new_folder)(
                                            &parent_for_new_folder,
                                            window,
                                            cx,
                                        );
                                    }),
                            )
                        })
                        .when(show_rename, |card| {
                            card.child(
                                div()
                                    .id("file-ctx-rename")
                                    .debug_selector(|| "file-ctx-rename".to_string())
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(aera_ui::rem_px(12.0))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .child(render_icon(Icon::Pencil, 13.0, theme.gutter_foreground))
                                    .child("Rename")
                                    .on_click(move |_, window, cx| {
                                        (cb_rename.on_rename)(
                                            &full_for_rename,
                                            is_dir_for_rename,
                                            window,
                                            cx,
                                        );
                                    }),
                            )
                        })
                        .when(show_divider_after_edit, |card| {
                            card.child(
                                div()
                                    .w_full()
                                    .h(px(1.0))
                                    .my(px(2.0))
                                    .bg(theme.gutter_foreground.alpha(0.18)),
                            )
                        })
                        .when(show_open_system, |card| {
                            card.child(
                                div()
                                    .id("file-ctx-open-system")
                                    .debug_selector(|| "file-ctx-open-system".to_string())
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(aera_ui::rem_px(12.0))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .child(render_icon(Icon::Files, 13.0, theme.gutter_foreground))
                                    .child("Open with Default App")
                                    .on_click(move |_, _, cx| {
                                        (cb_system.on_open_system)(&full_for_system, cx);
                                    }),
                            )
                        })
                        .when(show_reveal, |card| {
                            card.child(
                                div()
                                    .id("file-ctx-reveal-path")
                                    .debug_selector(|| "file-ctx-reveal-path".to_string())
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(aera_ui::rem_px(12.0))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .child(render_icon(
                                        Icon::FolderOpen,
                                        13.0,
                                        theme.gutter_foreground,
                                    ))
                                    .child(reveal_in_file_manager_label())
                                    .on_click(move |_, _, cx| {
                                        (cb_reveal.on_reveal_path)(&full_for_reveal, cx);
                                    }),
                            )
                        })
                        .when(show_divider_before_trash, |card| {
                            card.child(
                                div()
                                    .w_full()
                                    .h(px(1.0))
                                    .my(px(2.0))
                                    .bg(theme.gutter_foreground.alpha(0.18)),
                            )
                        })
                        .when(show_trash, |card| {
                            card.child(
                                div()
                                    .id("file-ctx-trash")
                                    .debug_selector(|| "file-ctx-trash".to_string())
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(aera_ui::rem_px(12.0))
                                    .text_color(danger_color)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(danger_color.alpha(0.14)))
                                    .child(render_icon(Icon::Trash, 13.0, danger_color))
                                    .child(move_to_trash_label(menu.is_local))
                                    .on_click(move |_, _, cx| {
                                        (cb_trash.on_trash)(&full_for_trash, cx);
                                    }),
                            )
                        }),
                ),
        ))
        .into_any_element()
}

pub(crate) fn render_markdown_preview_header_extra(
    panel_id: PanelId,
    rel_path: &str,
    preview_view: &Entity<MarkdownPreviewView>,
    theme: &'static Theme,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    on_view_source: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let search_open = preview_view.read(cx).is_search_open();
    let search_color = if search_open {
        theme.accent
    } else {
        theme.gutter_foreground
    };

    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path).to_string();
    let parent_dir = rel_path
        .rsplit_once('/')
        .map(|(dir, _)| dir.to_string())
        .filter(|dir| !dir.is_empty());

    let view_for_find = preview_view.clone();

    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex_shrink_0()
                        .pl(px(4.0))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(aera_file_icons::render_file_icon(
                            &file_name,
                            13.0,
                            theme.gutter_foreground,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.foreground)
                                .whitespace_nowrap()
                                .child(file_name),
                        ),
                )
                .when_some(parent_dir, |el, dir| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(11.0))
                            .text_color(theme.gutter_foreground.alpha(0.8))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(dir),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_0p5()
                .child(
                    IconButton::new(
                        ("md-preview-find", panel_id.index()),
                        Icon::Search,
                        search_color,
                        theme,
                        move |_, window, cx| {
                            cx.stop_propagation();
                            view_for_find.update(cx, |view, cx| {
                                if view.is_search_open() {
                                    view.close_search(Some(window), cx);
                                } else {
                                    view.open_search(window, cx);
                                }
                            });
                        },
                    )
                    .icon_size(12.5)
                    .frame(22.0, 22.0, 5.0)
                    .tooltip(
                        format!("Find in Preview ({})", aera_ui::shortcut_label!("F")),
                        theme,
                    ),
                )
                .child(
                    IconButton::new(
                        ("md-preview-source", panel_id.index()),
                        Icon::Editor,
                        theme.gutter_foreground,
                        theme,
                        move |_, window, cx| {
                            cx.stop_propagation();
                            on_view_source(window, cx);
                        },
                    )
                    .icon_size(13.0)
                    .frame(22.0, 22.0, 5.0)
                    .tooltip(
                        format!("View Source ({})", aera_ui::shortcut_label!("E")),
                        theme,
                    ),
                )
                .child(
                    IconButton::new(
                        ("close-md-preview-btn", panel_id.index()),
                        Icon::Close,
                        theme.gutter_foreground,
                        theme,
                        move |_, window, cx| {
                            cx.stop_propagation();
                            on_close(window, cx);
                        },
                    )
                    .icon_size(13.0)
                    .frame(22.0, 22.0, 5.0)
                    .tooltip("Close Preview (Esc)", theme),
                ),
        )
        .into_any_element()
}

pub(crate) fn resolve_project_file_path(
    rel_path: &str,
    repo_root: Option<&Path>,
    project_path: Option<&Path>,
    files_root: Option<&Path>,
) -> Option<PathBuf> {
    let candidate = Path::new(rel_path);
    if candidate.is_absolute() {
        return Some(candidate.to_path_buf());
    }
    let bases = [repo_root, project_path, files_root];
    for base in bases.into_iter().flatten() {
        let joined = base.join(candidate);
        if joined.exists() {
            return Some(joined);
        }
    }
    bases
        .into_iter()
        .flatten()
        .next()
        .map(|base| base.join(candidate))
}

pub(crate) fn relative_display_path(
    full_path: &Path,
    repo_root: Option<&Path>,
    project_path: Option<&Path>,
    files_root: Option<&Path>,
) -> String {
    for base in [repo_root, project_path, files_root].into_iter().flatten() {
        if let Ok(rel) = full_path.strip_prefix(base) {
            let s = rel.to_string_lossy();
            return if s.contains('\\') {
                s.replace('\\', "/")
            } else {
                s.into_owned()
            };
        }
    }
    full_path.to_string_lossy().to_string()
}

pub(crate) fn markdown_candidate_in_multibuffer(
    view: &MultiBufferView,
    selected_tree_file: Option<&str>,
) -> Option<String> {
    let excerpts = &view.display_map.multi_buffer.excerpts;
    if let Some(sel) = view.selection
        && let Some(ex_idx) = view
            .display_map
            .excerpt_index_for_display_line(sel.head.row)
        && let Some(ex) = excerpts.get(ex_idx)
        && ex.file_status != FileDiffStatus::Deleted
        && is_markdown_path(&ex.file_path)
    {
        return Some(ex.file_path.to_string());
    }

    if let Some(selected) = selected_tree_file
        && is_markdown_path(selected)
        && excerpts.iter().any(|ex| {
            ex.file_path.as_ref() == selected && ex.file_status != FileDiffStatus::Deleted
        })
    {
        return Some(selected.to_string());
    }

    if view.display_map.total_display_lines() > 0 {
        let top_line = view.display_map.line_at_y(
            view.current_scroll_y.max(0.0),
            view.theme.line_height,
            view.theme.header_height(),
        );
        if let Some(ex_idx) = view.display_map.excerpt_index_for_display_line(top_line)
            && let Some(ex) = excerpts.get(ex_idx)
            && ex.file_status != FileDiffStatus::Deleted
            && is_markdown_path(&ex.file_path)
        {
            return Some(ex.file_path.to_string());
        }
    }

    excerpts
        .iter()
        .find(|ex| ex.file_status != FileDiffStatus::Deleted && is_markdown_path(&ex.file_path))
        .map(|ex| ex.file_path.to_string())
}

pub(crate) fn extract_file_text_from_multibuffer(
    mb: &MultiBuffer,
    rel_path: &str,
) -> Option<String> {
    let mut out = String::new();
    let mut has_any = false;
    let mut seen_bufs = std::collections::HashSet::new();
    for ex in &mb.excerpts {
        if ex.file_path.as_ref() != rel_path {
            continue;
        }
        if let Some(buf) = mb.buffer(ex.buffer_id) {
            if buf.is_lazy_diff() {
                if let Some(ref hunk) = ex.hunk {
                    for dl in hunk.lines() {
                        if dl.kind != aera_multibuffer::DiffLineKind::Deleted {
                            if has_any {
                                out.push('\n');
                            }
                            out.push_str(dl.text);
                            has_any = true;
                        }
                    }
                }
            } else if seen_bufs.insert(ex.buffer_id) {
                for line in buf.lines_iter() {
                    if has_any {
                        out.push('\n');
                    }
                    out.push_str(line);
                    has_any = true;
                }
            }
        }
    }
    has_any.then_some(out)
}

fn normalize_path_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

pub(crate) fn changed_paths_match_preview(
    changed_paths: &[String],
    rel_path: &str,
    full_path: &Path,
    roots: &[Option<&Path>],
) -> bool {
    let norm_rel = rel_path.replace('\\', "/");
    let norm_rel = norm_rel.strip_prefix("./").unwrap_or(&norm_rel);
    let norm_full = normalize_path_lexical(full_path);
    let canon_full = full_path.canonicalize().ok();

    changed_paths.iter().any(|p| {
        let p_norm_str = p.replace('\\', "/");
        let p_trimmed = p_norm_str.strip_prefix("./").unwrap_or(&p_norm_str);
        if p_trimmed == norm_rel {
            return true;
        }
        let p_path = Path::new(p);
        if normalize_path_lexical(p_path) == norm_full {
            return true;
        }
        for root in roots.iter().flatten() {
            let joined = root.join(p_path);
            if normalize_path_lexical(&joined) == norm_full {
                return true;
            }
            if let Some(ref cf) = canon_full
                && joined.canonicalize().ok().as_ref() == Some(cf)
            {
                return true;
            }
        }
        false
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aera_multibuffer::{Buffer, DisplayMap, Excerpt, MultiBuffer, MultiBufferTheme};
    use gpui::AppContext as _;
    use std::sync::Arc;

    #[test]
    fn resolve_project_file_path_prefers_existing_root() {
        let dir = std::env::temp_dir().join(format!("aera-md-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).expect("create temp dir");
        std::fs::write(dir.join("docs/guide.md"), "# Guide").expect("write md");

        let resolved = resolve_project_file_path("docs/guide.md", Some(&dir), None, None);
        assert_eq!(resolved, Some(dir.join("docs/guide.md")));
        assert_eq!(
            relative_display_path(&dir.join("docs/guide.md"), Some(&dir), None, None),
            "docs/guide.md"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changed_paths_match_preview_handles_relative_and_joined_paths() {
        let root = Path::new("/tmp/repo");
        let full = root.join("docs/README.md");
        assert!(changed_paths_match_preview(
            &["src/main.rs".into(), "docs/README.md".into()],
            "docs/README.md",
            &full,
            &[Some(root)],
        ));
        assert!(changed_paths_match_preview(
            &["docs/README.md".into()],
            "./docs/README.md",
            &root.join("sub/../docs/README.md"),
            &[Some(root)],
        ));
        assert!(!changed_paths_match_preview(
            &["src/main.rs".into()],
            "docs/README.md",
            &full,
            &[Some(root)],
        ));
    }

    #[gpui::test]
    fn markdown_candidate_in_multibuffer_prefers_cursor_then_visible_then_first(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut mb = MultiBuffer::new();
        let b1 = mb.add_buffer(Buffer::new(
            "src/main.rs",
            vec!["fn main() {}".into()],
            1,
            0,
            0,
        ));
        mb.add_excerpt(Excerpt::new(
            b1,
            "src/main.rs",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));
        let b2 = mb.add_buffer(Buffer::new("README.md", vec!["# Hello".into()], 1, 0, 0));
        mb.add_excerpt(Excerpt::new(
            b2,
            "README.md",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));
        let b3 = mb.add_buffer(Buffer::new("docs/notes.mdx", vec!["Notes".into()], 1, 0, 0));
        mb.add_excerpt(Excerpt::new(
            b3,
            "docs/notes.mdx",
            FileDiffStatus::Added,
            0..1,
            None,
            true,
        ));

        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let view = cx.new(|cx| MultiBufferView::new(dm, theme, cx));

        view.update(cx, |v, _| {
            assert_eq!(
                markdown_candidate_in_multibuffer(v, None),
                Some("README.md".to_string())
            );
            assert_eq!(
                markdown_candidate_in_multibuffer(v, Some("docs/notes.mdx")),
                Some("docs/notes.mdx".to_string())
            );
        });
    }
}
