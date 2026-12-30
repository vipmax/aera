//! Context menu state and rendering for chat links, file attachments, and inline images.

use std::sync::Arc;

use gpui::{
    Anchor, AnyElement, ClipboardItem, Context, CursorStyle, Image, MouseButton, Pixels, Point,
    SharedString, anchored, deferred, div, prelude::*, px,
};

use crate::chat_selection::{ChatLinkTarget, classify_chat_link};
use crate::chat_view::{ChatView, OpenFileRequested, PreviewMarkdownRequested};
use crate::inline_image::sanitized_inline_zoom;
use crate::theme::ChatTheme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilePathAction {
    OpenWithSystem,
    RevealInFileManager,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePathActionRequested {
    pub path: String,
    pub action: FilePathAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptFileActionRequested {
    Open { path: String },
    PreviewMarkdown { path: String },
    OpenWithSystem { path: String },
    RevealInFileManager { path: String },
}

pub(crate) const fn reveal_in_file_manager_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Reveal in Explorer"
    } else {
        "Open in File Manager"
    }
}

pub(crate) fn is_markdown_file_path(path: &str) -> bool {
    let trimmed = path.trim();
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let Some(ext) = std::path::Path::new(without_query)
        .extension()
        .and_then(|e| e.to_str())
    else {
        return false;
    };
    ["md", "markdown", "mdx", "mkd"]
        .iter()
        .any(|c| ext.eq_ignore_ascii_case(c))
}

#[derive(Clone, Debug)]
pub(crate) enum LinkContextTarget {
    File {
        path: String,
        line: Option<usize>,
        is_dir: bool,
        toggle_tool: Option<(u64, usize, bool)>,
        reset_video_zoom: Option<(u64, usize)>,
    },
    External {
        url: String,
    },
    Image {
        item_id: u64,
        image: Arc<Image>,
        source_uri: Option<String>,
        zoom: f32,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct LinkContextMenuState {
    pub target: LinkContextTarget,
    pub anchor: Point<Pixels>,
}

pub(crate) fn context_menu_row(
    id: &'static str,
    label: impl Into<SharedString>,
    shortcut: &'static str,
    theme: &ChatTheme,
) -> gpui::Stateful<gpui::Div> {
    let hover_bg = theme.hover;
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .w_full()
        .px(px(8.))
        .py(px(5.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .text_size(aera_ui::rem_px(12.))
        .text_color(theme.fg)
        .cursor(CursorStyle::PointingHand)
        .hover(move |s| s.bg(hover_bg))
        .child(label.into())
        .when(!shortcut.is_empty(), |d| {
            d.child(
                div()
                    .text_size(aera_ui::rem_px(11.))
                    .text_color(theme.muted)
                    .child(shortcut),
            )
        })
}

pub(crate) fn context_menu_divider(theme: &ChatTheme) -> gpui::Div {
    div()
        .h(px(1.))
        .my(px(2.))
        .mx(px(4.))
        .bg(theme.border_subtle)
}

pub(crate) fn context_menu_card(id: &'static str, theme: &ChatTheme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .w(px(220.))
        .p(px(5.))
        .rounded(px(10.))
        .bg(theme.surface_elevated)
        .border_1()
        .border_color(theme.border_strong)
        .shadow_md()
        .occlude()
        .cursor(CursorStyle::Arrow)
        .flex()
        .flex_col()
        .gap(px(2.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
}

pub(crate) fn open_label_for_path(path: &str) -> &'static str {
    let p = std::path::Path::new(path);
    if crate::inline_image::is_raster_image_path(p) {
        "Open in Viewer"
    } else if cfg!(target_os = "macos")
        && (crate::inline_image::is_native_macos_video_path(p)
            || crate::inline_image::is_native_macos_audio_path(p))
    {
        "Open in Player"
    } else {
        "Open"
    }
}

pub(crate) fn format_path_with_line(path: &str, line: Option<usize>) -> String {
    match line {
        Some(line) => format!("{path}:{line}"),
        None => path.to_string(),
    }
}

impl ChatView {
    pub(crate) fn open_link_context_menu_for_url(
        &mut self,
        url: &str,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = match classify_chat_link(url) {
            Some(ChatLinkTarget::File { path, line }) => {
                let is_dir = path.ends_with('/') || path.ends_with('\\');
                LinkContextTarget::File {
                    path,
                    line,
                    is_dir,
                    toggle_tool: None,
                    reset_video_zoom: None,
                }
            }
            Some(ChatLinkTarget::External(url)) => LinkContextTarget::External { url },
            None => return false,
        };
        self.set_link_context_menu(target, anchor, cx);
        true
    }

    pub(crate) fn open_file_attachment_context_menu(
        &mut self,
        path: String,
        is_dir: bool,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.set_link_context_menu(
            LinkContextTarget::File {
                path,
                line: None,
                is_dir,
                toggle_tool: None,
                reset_video_zoom: None,
            },
            anchor,
            cx,
        );
    }

    pub(crate) fn open_video_attachment_context_menu(
        &mut self,
        path: String,
        reset_video_zoom: Option<(u64, usize)>,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.set_link_context_menu(
            LinkContextTarget::File {
                path,
                line: None,
                is_dir: false,
                toggle_tool: None,
                reset_video_zoom,
            },
            anchor,
            cx,
        );
    }

    pub(crate) fn open_tool_image_context_menu(
        &mut self,
        path: String,
        toggle_tool: Option<(u64, usize, bool)>,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.set_link_context_menu(
            LinkContextTarget::File {
                path,
                line: None,
                is_dir: false,
                toggle_tool,
                reset_video_zoom: None,
            },
            anchor,
            cx,
        );
    }

    pub(crate) fn open_image_attachment_context_menu(
        &mut self,
        item_id: u64,
        image: Arc<Image>,
        source_uri: Option<String>,
        zoom: f32,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.set_link_context_menu(
            LinkContextTarget::Image {
                item_id,
                image,
                source_uri,
                zoom,
            },
            anchor,
            cx,
        );
    }

    fn set_link_context_menu(
        &mut self,
        target: LinkContextTarget,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.selection_state.is_selecting = false;
        self.selection_state.drag_pos = None;
        self.overlays.config_menu = None;
        self.overlays.checkpoint_menu = None;
        self.overlays.selection_menu = None;
        self.avatars.popover = None;
        self.overlays.link_menu = Some(LinkContextMenuState { target, anchor });
        self.clear_hover_state();
        cx.notify();
    }

    pub(crate) fn has_open_context_menu(&self) -> bool {
        self.overlays.link_menu.is_some()
            || self.overlays.selection_menu.is_some()
            || self.overlays.checkpoint_menu.is_some()
            || self.overlays.config_menu.is_some()
            || self.avatars.popover.is_some()
    }

    pub(crate) fn close_link_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.overlays.link_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn handle_prompt_file_action(
        ev: &PromptFileActionRequested,
        cx: &mut Context<Self>,
    ) {
        match ev {
            PromptFileActionRequested::Open { path } => {
                cx.emit(OpenFileRequested {
                    path: path.clone(),
                    line: None,
                });
            }
            PromptFileActionRequested::PreviewMarkdown { path } => {
                cx.emit(PreviewMarkdownRequested { path: path.clone() });
            }
            PromptFileActionRequested::OpenWithSystem { path } => {
                cx.emit(FilePathActionRequested {
                    path: path.clone(),
                    action: FilePathAction::OpenWithSystem,
                });
            }
            PromptFileActionRequested::RevealInFileManager { path } => {
                cx.emit(FilePathActionRequested {
                    path: path.clone(),
                    action: FilePathAction::RevealInFileManager,
                });
            }
        }
    }

    pub(super) fn render_link_context_menu(
        &self,
        menu: &LinkContextMenuState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let is_local = !self.is_remote_session;
        let mut card = context_menu_card("chat-link-menu", t).on_mouse_down_out(cx.listener(
            |this, _, _, cx| {
                this.close_link_context_menu(cx);
            },
        ));

        match &menu.target {
            LinkContextTarget::File {
                path,
                line,
                is_dir,
                toggle_tool,
                reset_video_zoom,
            } => {
                let path = path.clone();
                let line = *line;
                let is_dir = *is_dir;
                let reset_video_zoom = *reset_video_zoom;
                let show_open = !is_dir;
                let show_preview = !is_dir && is_markdown_file_path(&path);
                let show_open_system = !is_dir && is_local;
                let show_reveal = is_local;

                let has_open_section = show_open || show_preview || reset_video_zoom.is_some();
                let has_system_section = show_open_system || show_reveal;

                if show_open {
                    let open_path = path.clone();
                    card = card.child(
                        context_menu_row("link-ctx-open", open_label_for_path(&path), "", t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_link_context_menu(cx);
                                cx.emit(OpenFileRequested {
                                    path: open_path.clone(),
                                    line,
                                });
                            })),
                    );
                }
                if let Some((item_id, file_ix)) = reset_video_zoom {
                    card = card.child(
                        context_menu_row("link-ctx-reset-zoom", "Reset Zoom", "", t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.close_link_context_menu(cx);
                                this.reset_inline_video_zoom(item_id, file_ix, cx);
                            }),
                        ),
                    );
                }
                if show_preview {
                    let preview_path = path.clone();
                    card = card.child(
                        context_menu_row("link-ctx-preview-md", "Preview Markdown", "", t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_link_context_menu(cx);
                                cx.emit(PreviewMarkdownRequested {
                                    path: preview_path.clone(),
                                });
                            })),
                    );
                }
                if has_open_section && has_system_section {
                    card = card.child(context_menu_divider(t));
                }
                if show_open_system {
                    let sys_path = path.clone();
                    card = card.child(
                        context_menu_row("link-ctx-open-system", "Open with Default App", "", t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_link_context_menu(cx);
                                cx.emit(FilePathActionRequested {
                                    path: sys_path.clone(),
                                    action: FilePathAction::OpenWithSystem,
                                });
                            })),
                    );
                }
                if show_reveal {
                    let reveal_path = path.clone();
                    card = card.child(
                        context_menu_row("link-ctx-reveal", reveal_in_file_manager_label(), "", t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_link_context_menu(cx);
                                cx.emit(FilePathActionRequested {
                                    path: reveal_path.clone(),
                                    action: FilePathAction::RevealInFileManager,
                                });
                            })),
                    );
                }
                if has_open_section || has_system_section {
                    card = card.child(context_menu_divider(t));
                }
                let copy_path = format_path_with_line(&path, line);
                let copy_label = if line.is_some() {
                    "Copy Path with Line"
                } else {
                    "Copy Path"
                };
                card = card.child(
                    context_menu_row("link-ctx-copy-path", copy_label, "", t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            cx.write_clipboard(
                                gpui::ClipboardKind::Standard,
                                ClipboardItem::new_string(copy_path.clone()),
                            );
                            this.close_link_context_menu(cx);
                        }),
                    ),
                );
                if let Some((item_id, idx, expanded)) = *toggle_tool {
                    let toggle_label = if expanded {
                        "Hide Output"
                    } else {
                        "Show Output"
                    };
                    card = card.child(context_menu_divider(t)).child(
                        context_menu_row("link-ctx-toggle-tool-output", toggle_label, "", t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_link_context_menu(cx);
                                this.toggle_expanded_by_id(item_id, idx, cx);
                            })),
                    );
                }
            }
            LinkContextTarget::External { url } => {
                let open_url = url.clone();
                let copy_url = url.clone();
                card = card
                    .child(
                        context_menu_row("link-ctx-open-url", "Open in Browser", "", t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.close_link_context_menu(cx);
                                cx.open_url(&open_url);
                            }),
                        ),
                    )
                    .child(context_menu_divider(t))
                    .child(
                        context_menu_row("link-ctx-copy-url", "Copy Link", "", t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                cx.write_clipboard(
                                    gpui::ClipboardKind::Standard,
                                    ClipboardItem::new_string(copy_url.clone()),
                                );
                                this.close_link_context_menu(cx);
                            }),
                        ),
                    );
            }
            LinkContextTarget::Image {
                item_id,
                image,
                source_uri,
                zoom,
            } => {
                let item_id = *item_id;
                let copy_image = Arc::clone(image);
                let show_reset_zoom = (sanitized_inline_zoom(*zoom) - 1.0).abs() >= 0.005;
                let classified = source_uri.as_deref().and_then(classify_chat_link);

                card = card
                    .child(
                        context_menu_row("link-ctx-open-image", "Open in Viewer", "", t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.close_link_context_menu(cx);
                                this.open_chat_image_viewer(item_id, Some(window), cx);
                            }),
                        ),
                    )
                    .child(
                        context_menu_row("link-ctx-copy-image", "Copy Image", "", t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                cx.write_clipboard(
                                    gpui::ClipboardKind::Standard,
                                    ClipboardItem::new_image(&copy_image),
                                );
                                this.close_link_context_menu(cx);
                            }),
                        ),
                    );
                if show_reset_zoom {
                    card = card.child(
                        context_menu_row("link-ctx-reset-zoom", "Reset Zoom", "", t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.close_link_context_menu(cx);
                                this.reset_inline_image_zoom(item_id, cx);
                            }),
                        ),
                    );
                }

                match classified {
                    Some(ChatLinkTarget::File { path, .. }) => {
                        if is_local {
                            let sys_path = path.clone();
                            let reveal_path = path.clone();
                            card = card
                                .child(context_menu_divider(t))
                                .child(
                                    context_menu_row(
                                        "link-ctx-open-system",
                                        "Open with Default App",
                                        "",
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.close_link_context_menu(cx);
                                            cx.emit(FilePathActionRequested {
                                                path: sys_path.clone(),
                                                action: FilePathAction::OpenWithSystem,
                                            });
                                        },
                                    )),
                                )
                                .child(
                                    context_menu_row(
                                        "link-ctx-reveal",
                                        reveal_in_file_manager_label(),
                                        "",
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.close_link_context_menu(cx);
                                            cx.emit(FilePathActionRequested {
                                                path: reveal_path.clone(),
                                                action: FilePathAction::RevealInFileManager,
                                            });
                                        },
                                    )),
                                );
                        }
                        card = card.child(context_menu_divider(t)).child(
                            context_menu_row("link-ctx-copy-path", "Copy Path", "", t).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    cx.write_clipboard(
                                        gpui::ClipboardKind::Standard,
                                        ClipboardItem::new_string(path.clone()),
                                    );
                                    this.close_link_context_menu(cx);
                                }),
                            ),
                        );
                    }
                    Some(ChatLinkTarget::External(url)) => {
                        let open_url = url.clone();
                        let copy_url = url;
                        card =
                            card.child(context_menu_divider(t))
                                .child(
                                    context_menu_row("link-ctx-open-url", "Open in Browser", "", t)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.close_link_context_menu(cx);
                                            cx.open_url(&open_url);
                                        })),
                                )
                                .child(
                                    context_menu_row("link-ctx-copy-url", "Copy Link", "", t)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_clipboard(
                                                gpui::ClipboardKind::Standard,
                                                ClipboardItem::new_string(copy_url.clone()),
                                            );
                                            this.close_link_context_menu(cx);
                                        })),
                                );
                    }
                    None => {}
                }
            }
        }

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .position(menu.anchor)
                .snap_to_window_with_margin(px(8.))
                .child(card),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::Cursor;
    use std::rc::Rc;

    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };
    use gpui::{
        ClipboardItem, ImageFormat, Modifiers, MouseButton, TestAppContext,
        TestBackgroundExecutorExt as _, point, px,
    };

    use super::{
        FilePathAction, FilePathActionRequested, PromptFileActionRequested, format_path_with_line,
        is_markdown_file_path, open_label_for_path,
    };
    use crate::acp_client::AcpEvent;
    use crate::chat_view::{ChatView, OpenFileRequested, PreviewMarkdownRequested, bind_chat_keys};
    use crate::model::{AuthorRole, ChatBlockItem, FileAttachment};
    use crate::text_input::{self, PromptInput};

    fn right_click(cx: &mut gpui::VisualTestContext, pt: gpui::Point<gpui::Pixels>) {
        cx.simulate_mouse_down(pt, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(pt, MouseButton::Right, Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    fn click_menu_row(cx: &mut gpui::VisualTestContext, id: &'static str) {
        let bounds = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        let center = bounds.center();
        cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    fn sample_png_bytes() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(120, 90, image::Rgba([80, 140, 220, 255]));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    }

    #[test]
    fn context_menu_helpers_classify_markdown_images_and_lines() {
        assert!(is_markdown_file_path("README.md"));
        assert!(is_markdown_file_path("/tmp/docs/GUIDE.MARKDOWN#L4"));
        assert!(is_markdown_file_path("notes.mdx?raw=1"));
        assert!(!is_markdown_file_path("src/main.rs"));
        assert!(!is_markdown_file_path("docs/"));

        assert_eq!(open_label_for_path("demo.gif"), "Open in Viewer");
        assert_eq!(open_label_for_path("src/main.rs"), "Open");

        assert_eq!(format_path_with_line("src/lib.rs", None), "src/lib.rs");
        assert_eq!(
            format_path_with_line("src/lib.rs", Some(42)),
            "src/lib.rs:42"
        );
    }

    #[gpui::test]
    fn chat_link_context_menu_handles_file_and_external_links(cx: &mut TestAppContext) {
        cx.update(text_input::bind_keys);
        cx.update(bind_chat_keys);

        let (cmd_tx, _cmd_rx) = async_channel::unbounded();
        let (view, mut cx) = cx.add_window_view(|window, cx| {
            let mut v = ChatView::new_empty(window, cx);
            v.acp.cmd_tx = Some(cmd_tx);
            v.acp.is_acp = true;
            v
        });
        let cx = &mut cx;

        let opened: Rc<RefCell<Vec<OpenFileRequested>>> = Rc::new(RefCell::new(Vec::new()));
        let previewed: Rc<RefCell<Vec<PreviewMarkdownRequested>>> =
            Rc::new(RefCell::new(Vec::new()));
        let file_actions: Rc<RefCell<Vec<FilePathActionRequested>>> =
            Rc::new(RefCell::new(Vec::new()));

        let opened_cb = opened.clone();
        let previewed_cb = previewed.clone();
        let file_actions_cb = file_actions.clone();
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &OpenFileRequested, _| {
                opened_cb.borrow_mut().push(ev.clone());
            })
            .detach();
            cx.subscribe(&view, move |_, ev: &PreviewMarkdownRequested, _| {
                previewed_cb.borrow_mut().push(ev.clone());
            })
            .detach();
            cx.subscribe(&view, move |_, ev: &FilePathActionRequested, _| {
                file_actions_cb.borrow_mut().push(ev.clone());
            })
            .detach();
            view.update(cx, |v, cx| {
                v.input_state.update(cx, |input, cx| {
                    input.set_value("show links", cx);
                });
                v.submit_input(cx);
                let sid = v.model.session_id.clone();
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        sid,
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(
                                "[README.md](file:///tmp/demo/README.md#L12) and [Docs](https://example.com/docs)",
                            ),
                        ))),
                    )),
                    cx,
                );
                v.handle_acp_event(
                    AcpEvent::TurnFinished {
                        stop_reason: "end_turn".to_string(),
                    },
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });

        let link_mid = |cx: &mut gpui::VisualTestContext, url: &str| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let v = view.read(cx);
                let blocks = v.selection_state.rendered_texts.borrow();
                let blk = blocks
                    .iter()
                    .rev()
                    .find(|b| b.links.iter().any(|l| l.url == url))
                    .expect("rendered link block");
                let link = blk.links.iter().find(|l| l.url == url).expect("link");
                let mut mid = link.range.start + (link.range.len() / 2);
                while !blk.plain.is_char_boundary(mid) {
                    mid += 1;
                }
                let pos = blk
                    .layout
                    .position_for_index(mid)
                    .expect("link glyph position");
                point(pos.x + px(2.0), pos.y + px(8.0))
            })
        };

        let file_pt = link_mid(cx, "file:///tmp/demo/README.md#L12");
        right_click(cx, file_pt);
        assert!(cx.debug_bounds("chat-link-menu").is_some());
        assert!(cx.debug_bounds("link-ctx-open").is_some());
        assert!(cx.debug_bounds("link-ctx-preview-md").is_some());
        assert!(cx.debug_bounds("link-ctx-open-system").is_some());
        assert!(cx.debug_bounds("link-ctx-reveal").is_some());
        assert!(cx.debug_bounds("link-ctx-copy-path").is_some());

        // Escape closes link menu.
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("chat-link-menu").is_none());

        // Open, Preview Markdown, Open with Default App, Reveal, Copy Path with Line.
        right_click(cx, file_pt);
        click_menu_row(cx, "link-ctx-open");
        right_click(cx, file_pt);
        click_menu_row(cx, "link-ctx-preview-md");
        right_click(cx, file_pt);
        click_menu_row(cx, "link-ctx-open-system");
        right_click(cx, file_pt);
        click_menu_row(cx, "link-ctx-reveal");
        right_click(cx, file_pt);
        click_menu_row(cx, "link-ctx-copy-path");

        assert_eq!(
            *opened.borrow(),
            vec![OpenFileRequested {
                path: "/tmp/demo/README.md".to_string(),
                line: Some(12),
            }]
        );
        assert_eq!(
            *previewed.borrow(),
            vec![PreviewMarkdownRequested {
                path: "/tmp/demo/README.md".to_string(),
            }]
        );
        assert_eq!(
            *file_actions.borrow(),
            vec![
                FilePathActionRequested {
                    path: "/tmp/demo/README.md".to_string(),
                    action: FilePathAction::OpenWithSystem,
                },
                FilePathActionRequested {
                    path: "/tmp/demo/README.md".to_string(),
                    action: FilePathAction::RevealInFileManager,
                },
            ]
        );
        assert_eq!(
            cx.update(|_, cx| cx
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text())),
            Some("/tmp/demo/README.md:12".to_string())
        );

        // External URL link menu shows Open in Browser + Copy Link.
        let ext_pt = link_mid(cx, "https://example.com/docs");
        right_click(cx, ext_pt);
        assert!(cx.debug_bounds("link-ctx-open-url").is_some());
        assert!(cx.debug_bounds("link-ctx-copy-url").is_some());
        click_menu_row(cx, "link-ctx-copy-url");
        assert_eq!(
            cx.update(|_, cx| cx
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text())),
            Some("https://example.com/docs".to_string())
        );
    }

    #[gpui::test]
    fn chat_file_attachment_context_menu_handles_file_and_directory(cx: &mut TestAppContext) {
        cx.update(text_input::bind_keys);
        cx.update(bind_chat_keys);

        let (cmd_tx, _cmd_rx) = async_channel::unbounded();
        let (view, mut cx) = cx.add_window_view(|window, cx| {
            let mut v = ChatView::new_empty(window, cx);
            v.acp.cmd_tx = Some(cmd_tx);
            v.model.items.push(ChatBlockItem::files(
                100,
                1,
                AuthorRole::User,
                vec![
                    FileAttachment {
                        path: "/tmp/demo/app.rs".to_string(),
                        name: "app.rs".to_string(),
                        is_dir: false,
                        zoom: None,
                    },
                    FileAttachment {
                        path: "/tmp/demo/src".to_string(),
                        name: "src".to_string(),
                        is_dir: true,
                        zoom: None,
                    },
                ],
            ));
            v.list_state.reset(v.model.items.len() + 1);
            v
        });
        let cx = &mut cx;

        let opened: Rc<RefCell<Vec<OpenFileRequested>>> = Rc::new(RefCell::new(Vec::new()));
        let opened_cb = opened.clone();
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &OpenFileRequested, _| {
                opened_cb.borrow_mut().push(ev.clone());
            })
            .detach();
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });

        let file_pill_pt = cx
            .debug_bounds("chat-file-pill-0")
            .expect("file pill bounds")
            .center();

        // Hovering shows the path tooltip normally.
        cx.simulate_mouse_move(file_pill_pt, None, Modifiers::default());
        cx.background_executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("header-tooltip").is_some(),
            "hovering file pill without context menu should show tooltip"
        );

        // Opening the context menu must immediately hide and suppress the path tooltip.
        right_click(cx, file_pill_pt);
        assert!(cx.debug_bounds("chat-link-menu").is_some());
        assert!(
            cx.debug_bounds("header-tooltip").is_none(),
            "path tooltip must be hidden while context menu is open"
        );
        cx.simulate_mouse_move(file_pill_pt, None, Modifiers::default());
        cx.background_executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("header-tooltip").is_none(),
            "path tooltip must stay suppressed while context menu is open"
        );

        assert!(cx.debug_bounds("link-ctx-open").is_some());
        assert!(cx.debug_bounds("link-ctx-open-system").is_some());
        assert!(cx.debug_bounds("link-ctx-reveal").is_some());
        click_menu_row(cx, "link-ctx-open");
        assert_eq!(
            *opened.borrow(),
            vec![OpenFileRequested {
                path: "/tmp/demo/app.rs".to_string(),
                line: None,
            }]
        );

        // Directory attachment hides Open and Open with Default App.
        let dir_pill_pt = cx
            .debug_bounds("chat-file-pill-1")
            .expect("dir pill bounds")
            .center();
        right_click(cx, dir_pill_pt);
        assert!(cx.debug_bounds("chat-link-menu").is_some());
        assert!(cx.debug_bounds("link-ctx-open").is_none());
        assert!(cx.debug_bounds("link-ctx-open-system").is_none());
        assert!(cx.debug_bounds("link-ctx-reveal").is_some());
        click_menu_row(cx, "link-ctx-copy-path");
        assert_eq!(
            cx.update(|_, cx| cx
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text())),
            Some("/tmp/demo/src".to_string())
        );

        // Remote session hides OS-local actions on file attachments.
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.is_remote_session = true;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        right_click(cx, file_pill_pt);
        assert!(cx.debug_bounds("link-ctx-open").is_some());
        assert!(cx.debug_bounds("link-ctx-open-system").is_none());
        assert!(cx.debug_bounds("link-ctx-reveal").is_none());
        assert!(cx.debug_bounds("link-ctx-copy-path").is_some());
    }

    #[gpui::test]
    fn prompt_input_attachment_context_menu_handles_file_and_image_attachments(
        cx: &mut TestAppContext,
    ) {
        cx.update(text_input::bind_keys);
        let dir = std::env::temp_dir().join(format!(
            "aera-prompt-att-ctx-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let md_path = dir.join("notes.md");
        std::fs::write(&md_path, "# Hello\n").expect("write md");

        let (input, mut cx) = cx.add_window_view(|_, cx| PromptInput::new("Type...", cx));
        let cx = &mut cx;
        let actions: Rc<RefCell<Vec<PromptFileActionRequested>>> =
            Rc::new(RefCell::new(Vec::new()));
        let actions_cb = actions.clone();

        cx.update(|window, cx| {
            cx.subscribe(&input, move |_, ev: &PromptFileActionRequested, _| {
                actions_cb.borrow_mut().push(ev.clone());
            })
            .detach();
            input.update(cx, |inp, cx| {
                inp.insert_file(&md_path, None, false, cx);
                inp.insert_image_bytes(
                    sample_png_bytes(),
                    "image/png",
                    ImageFormat::PNG,
                    window,
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });

        let pill_pt = cx
            .debug_bounds("prompt-file-pill")
            .expect("prompt file pill")
            .center();
        right_click(cx, pill_pt);
        assert!(cx.debug_bounds("prompt-attachment-menu").is_some());
        assert!(cx.debug_bounds("prompt-context-menu").is_none());
        assert!(cx.debug_bounds("prompt-att-open").is_some());
        assert!(cx.debug_bounds("prompt-att-preview-md").is_some());
        assert!(cx.debug_bounds("prompt-att-open-system").is_some());
        assert!(cx.debug_bounds("prompt-att-reveal").is_some());
        assert!(cx.debug_bounds("prompt-att-remove").is_some());

        click_menu_row(cx, "prompt-att-preview-md");
        assert_eq!(
            *actions.borrow(),
            vec![PromptFileActionRequested::PreviewMarkdown {
                path: md_path.to_string_lossy().into_owned(),
            }]
        );

        right_click(cx, pill_pt);
        click_menu_row(cx, "prompt-att-copy-path");
        assert_eq!(
            cx.update(|_, cx| cx
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text())),
            Some(md_path.to_string_lossy().into_owned())
        );

        right_click(cx, pill_pt);
        click_menu_row(cx, "prompt-att-remove");
        assert_eq!(
            cx.update(|_, cx| input.read(cx).attachments().len()),
            1,
            "removing file attachment should leave only image attachment"
        );

        // Right-clicking image attachment opens attachment menu and copies/removes image.
        let img_bounds = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let inp = input.read(cx);
            let layout = inp.attachment_layouts_for_test();
            assert_eq!(layout.len(), 1);
            layout[0]
        });
        right_click(cx, img_bounds.center());
        assert!(cx.debug_bounds("prompt-attachment-menu").is_some());
        assert!(cx.debug_bounds("prompt-att-open-image").is_some());
        assert!(cx.debug_bounds("prompt-att-copy-image").is_some());
        assert!(cx.debug_bounds("prompt-att-remove").is_some());
        click_menu_row(cx, "prompt-att-copy-image");
        let copied_img = cx.update(|_, cx| {
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| ClipboardItem::text(&item).is_none().then_some(item))
        });
        assert!(copied_img.is_some());

        right_click(cx, img_bounds.center());
        click_menu_row(cx, "prompt-att-remove");
        assert_eq!(cx.update(|_, cx| input.read(cx).attachments().len()), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
