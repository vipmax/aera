//! Interactive remote directory browser for `Projects -> Remote`.

use std::borrow::Cow;

use aera_remote::client::ConnectionState;
use aera_remote::protocol::rpc::RemoteDirEntry;
use gpui::{
    Context, CursorStyle, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Styled, div, point, px,
};

use crate::icons::{Icon, render_icon};
use crate::remote_acp::spawn_on_tokio;

use super::*;

#[derive(Debug)]
pub(crate) struct RemoteFolderBrowserState {
    pub(crate) open: bool,
    pub(crate) host_id: Option<String>,
    pub(crate) current_dir: Option<String>,
    pub(crate) resolved_home: Option<String>,
    pub(crate) entries: Vec<RemoteDirEntry>,
    pub(crate) loading: bool,
    pub(crate) connecting: bool,
    pub(crate) error: Option<String>,
    pub(crate) generation: u64,
    pub(crate) scroll_handle: gpui::ScrollHandle,
}

impl Default for RemoteFolderBrowserState {
    fn default() -> Self {
        Self {
            open: false,
            host_id: None,
            current_dir: None,
            resolved_home: None,
            entries: Vec::new(),
            loading: false,
            connecting: false,
            error: None,
            generation: 0,
            scroll_handle: gpui::ScrollHandle::new(),
        }
    }
}

impl RemoteFolderBrowserState {
    pub(crate) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.loading = false;
        self.connecting = false;
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.invalidate();
    }

    pub(crate) fn reset(&mut self) {
        self.close();
        self.host_id = None;
        self.current_dir = None;
        self.resolved_home = None;
        self.entries.clear();
        self.error = None;
        self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
    }
}

fn remote_posix_parent_slice(path: &str) -> Option<&str> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "/" || trimmed == "~" {
        return None;
    }
    let without_trailing = trimmed.trim_end_matches('/');
    if without_trailing.is_empty() {
        return None;
    }
    let (parent, _) = without_trailing.rsplit_once('/')?;
    if parent.is_empty() {
        Some("/")
    } else {
        Some(parent)
    }
}

pub(crate) fn remote_posix_parent(path: &str) -> Option<String> {
    remote_posix_parent_slice(path).map(str::to_string)
}

pub(crate) fn normalize_remote_browse_target(
    raw_input: &str,
    active_remote_path: Option<&str>,
    default_cwd: Option<&str>,
) -> String {
    let trimmed_input = raw_input.trim();
    if !trimmed_input.is_empty() {
        return trimmed_input.to_string();
    }
    if let Some(active) = active_remote_path.map(str::trim).filter(|s| !s.is_empty()) {
        return active.to_string();
    }
    if let Some(cwd) = default_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        return cwd.to_string();
    }
    "~".to_string()
}

pub(crate) fn format_remote_browser_path<'a>(
    resolved_path: &'a str,
    remote_home: Option<&str>,
) -> Cow<'a, str> {
    let trimmed = resolved_path.trim();
    let Some(home) = remote_home
        .map(str::trim)
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty())
    else {
        return Cow::Borrowed(trimmed);
    };

    if trimmed == home {
        return Cow::Borrowed("~");
    }
    if let Some(rest) = trimmed.strip_prefix(home)
        && rest.starts_with('/')
    {
        return Cow::Owned(format!("~{rest}"));
    }
    Cow::Borrowed(trimmed)
}

impl AeraApp {
    pub(crate) fn select_remote_host_in_popover(
        &mut self,
        host_id: String,
        cx: &mut Context<Self>,
    ) {
        let host_changed = self.project_popover.selected_host_id.as_deref() != Some(&host_id);
        let default_cwd = self
            .remote_hosts
            .iter()
            .find(|h| h.id == host_id)
            .and_then(|h| h.default_cwd.clone());
        let active_path_for_host = self
            .active_remote_project
            .as_ref()
            .filter(|p| p.host_id == host_id)
            .map(|p| p.remote_path.clone());

        self.project_popover.selected_host_id = Some(host_id.clone());

        if host_changed && self.project_popover.remote_browser.open {
            let next_target = normalize_remote_browse_target(
                "",
                active_path_for_host.as_deref(),
                default_cwd.as_deref(),
            );
            let input_value = if next_target == "~" {
                String::new()
            } else {
                next_target.clone()
            };
            self.project_popover
                .remote_path_input
                .update(cx, |input, cx| input.set_value(input_value, cx));
            self.browse_remote_directory(host_id, &next_target, true, cx);
            return;
        }

        if self
            .project_popover
            .remote_path_input
            .read(cx)
            .value()
            .trim()
            .is_empty()
            && let Some(cwd) = default_cwd
        {
            self.project_popover
                .remote_path_input
                .update(cx, |input, cx| input.set_value(cwd, cx));
        }
        cx.notify();
    }

    pub(crate) fn toggle_remote_folder_browser(&mut self, cx: &mut Context<Self>) {
        let Some(host_id) = self
            .project_popover
            .selected_host_id
            .clone()
            .or_else(|| {
                self.active_remote_project
                    .as_ref()
                    .map(|p| p.host_id.clone())
            })
            .or_else(|| self.remote_hosts.first().map(|h| h.id.clone()))
        else {
            self.project_popover.error =
                Some("Add or import an SSH host first before browsing remote folders.".to_string());
            cx.notify();
            return;
        };

        if self.project_popover.remote_browser.open
            && self.project_popover.remote_browser.host_id.as_deref() == Some(host_id.as_str())
        {
            self.close_remote_folder_browser(cx);
            return;
        }

        self.project_popover.selected_host_id = Some(host_id.clone());
        self.project_popover.error = None;

        let raw_input = self
            .project_popover
            .remote_path_input
            .read(cx)
            .value()
            .to_string();
        let active_path = self
            .active_remote_project
            .as_ref()
            .filter(|p| p.host_id == host_id)
            .map(|p| p.remote_path.clone());
        let default_cwd = self
            .remote_hosts
            .iter()
            .find(|h| h.id == host_id)
            .and_then(|h| h.default_cwd.clone());
        let target = normalize_remote_browse_target(
            &raw_input,
            active_path.as_deref(),
            default_cwd.as_deref(),
        );
        self.browse_remote_directory(host_id, &target, true, cx);
    }

    pub(crate) fn close_remote_folder_browser(&mut self, cx: &mut Context<Self>) {
        if self.project_popover.remote_browser.open {
            self.project_popover.remote_browser.close();
            cx.notify();
        }
    }

    pub(crate) fn refresh_remote_folder_browser(&mut self, cx: &mut Context<Self>) {
        let Some(host_id) = self
            .project_popover
            .remote_browser
            .host_id
            .clone()
            .or_else(|| self.project_popover.selected_host_id.clone())
        else {
            return;
        };

        let typed = self
            .project_popover
            .remote_path_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let current = self
            .project_popover
            .remote_browser
            .current_dir
            .clone()
            .unwrap_or_else(|| "~".to_string());
        let target = if !typed.is_empty() && typed != current {
            typed
        } else {
            current
        };
        self.browse_remote_directory(host_id, &target, true, cx);
    }

    pub(crate) fn browse_remote_directory(
        &mut self,
        host_id: String,
        target_path: &str,
        sync_input: bool,
        cx: &mut Context<Self>,
    ) {
        let trimmed_target = target_path.trim().to_string();
        let path_for_browse = if trimmed_target.is_empty() {
            "~".to_string()
        } else {
            trimmed_target
        };

        let remote_home = self
            .remote_host_meta
            .get(&host_id)
            .and_then(|m| m.remote_home.clone());

        let next_gen = self
            .project_popover
            .remote_browser
            .generation
            .wrapping_add(1);
        self.project_popover.remote_browser.generation = next_gen;
        self.project_popover.remote_browser.open = true;
        self.project_popover.remote_browser.host_id = Some(host_id.clone());
        self.project_popover.remote_browser.resolved_home = remote_home;
        self.project_popover.remote_browser.error = None;
        self.project_popover.error = None;

        let client_opt = self.remote_registry.get_client(&host_id);
        let is_ready = client_opt.as_ref().is_some_and(|c| {
            matches!(
                c.state(),
                ConnectionState::Connected { .. } | ConnectionState::Degraded { .. }
            )
        });

        let Some(client) = client_opt.filter(|_| is_ready) else {
            let already_connecting = self
                .remote_host_meta
                .get(&host_id)
                .is_some_and(|m| matches!(m.state, ConnectionState::Connecting { .. }));
            self.project_popover.remote_browser.current_dir = Some(path_for_browse);
            self.project_popover.remote_browser.entries.clear();
            self.project_popover.remote_browser.connecting = true;
            self.project_popover.remote_browser.loading = true;
            if already_connecting {
                cx.notify();
            } else {
                self.connect_remote_host(host_id, cx);
            }
            return;
        };

        self.project_popover.remote_browser.connecting = false;
        self.project_popover.remote_browser.loading = true;
        if self.project_popover.remote_browser.current_dir.is_none() {
            self.project_popover.remote_browser.current_dir = Some(path_for_browse.clone());
        }
        cx.notify();

        let query_path = path_for_browse.clone();
        cx.spawn(async move |this, cx| {
            let fetch_path = query_path.clone();
            let result = spawn_on_tokio(async move {
                let (stat_res, dirs_res) = tokio::join!(
                    client.fs_stat_metadata(fetch_path.clone()),
                    client.fs_read_dirs_batch(vec![fetch_path]),
                );
                (stat_res, dirs_res)
            })
            .await;

            let _ = this.update(cx, |app, cx| {
                let browser = &mut app.project_popover.remote_browser;
                if browser.generation != next_gen
                    || !browser.open
                    || browser.host_id.as_deref() != Some(host_id.as_str())
                {
                    return;
                }
                browser.loading = false;
                browser.connecting = false;

                match result {
                    Ok((stat_res, dirs_res)) => {
                        match stat_res {
                            Ok(stat) if !stat.exists => {
                                browser.current_dir = Some(query_path.clone());
                                browser.entries.clear();
                                browser.error = Some(format!("Folder not found: {query_path}"));
                                cx.notify();
                                return;
                            }
                            Ok(stat) if !stat.is_dir => {
                                browser.current_dir = Some(query_path.clone());
                                browser.entries.clear();
                                browser.error = Some(format!("Not a directory: {query_path}"));
                                cx.notify();
                                return;
                            }
                            Err(err) => {
                                browser.error = Some(err.to_string());
                                cx.notify();
                                return;
                            }
                            Ok(_) => {}
                        }

                        match dirs_res {
                            Ok(listings) => {
                                let (resolved_dir, entries) =
                                    if let Some(listing) = listings.into_iter().next() {
                                        let dirs: Vec<RemoteDirEntry> = listing
                                            .entries
                                            .into_iter()
                                            .filter(|entry| entry.is_dir)
                                            .collect();
                                        (listing.dir, dirs)
                                    } else {
                                        (query_path.clone(), Vec::new())
                                    };
                                browser.current_dir = Some(resolved_dir.clone());
                                browser.resolved_home = app
                                    .remote_host_meta
                                    .get(&host_id)
                                    .and_then(|m| m.remote_home.clone());
                                browser.entries = entries;
                                browser.error = None;
                                browser.scroll_handle.set_offset(point(px(0.0), px(0.0)));

                                if sync_input
                                    || app
                                        .project_popover
                                        .remote_path_input
                                        .read(cx)
                                        .value()
                                        .trim()
                                        .is_empty()
                                {
                                    app.project_popover
                                        .remote_path_input
                                        .update(cx, |input, cx| input.set_value(resolved_dir, cx));
                                }
                            }
                            Err(err) => {
                                browser.error = Some(err.to_string());
                            }
                        }
                    }
                    Err(join_err) => {
                        browser.error =
                            Some(format!("Failed reading remote directory: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn on_remote_host_connected_for_browser(
        &mut self,
        host_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.project_popover.remote_browser.open
            && self.project_popover.remote_browser.connecting
            && self.project_popover.remote_browser.host_id.as_deref() == Some(host_id)
        {
            let target = self
                .project_popover
                .remote_browser
                .current_dir
                .clone()
                .unwrap_or_else(|| "~".to_string());
            self.browse_remote_directory(host_id.to_string(), &target, true, cx);
        }
    }

    pub(crate) fn on_remote_host_failed_for_browser(&mut self, host_id: &str, error: String) {
        if self.project_popover.remote_browser.open
            && self.project_popover.remote_browser.connecting
            && self.project_popover.remote_browser.host_id.as_deref() == Some(host_id)
        {
            self.project_popover.remote_browser.connecting = false;
            self.project_popover.remote_browser.loading = false;
            self.project_popover.remote_browser.error = Some(error);
        }
    }

    pub(super) fn render_remote_folder_browser(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let browser = &self.project_popover.remote_browser;

        let current_dir = browser.current_dir.as_deref();
        let display_path = current_dir.map_or_else(
            || SharedString::new_static("~"),
            |dir| match format_remote_browser_path(dir, browser.resolved_home.as_deref()) {
                Cow::Borrowed("~") => SharedString::new_static("~"),
                cow => SharedString::from(cow.into_owned()),
            },
        );
        let can_go_up = current_dir.and_then(remote_posix_parent_slice).is_some();
        let has_current_dir = current_dir.is_some();

        div()
            .id("remote-folder-browser-card")
            .w_full()
            .p(px(6.0))
            .rounded(px(7.0))
            .bg(theme.panel_bg())
            .border_1()
            .border_color(border_color)
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("remote-browser-home")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(theme.row_alt_bg())
                            .border_1()
                            .border_color(border_color)
                            .text_size(aera_ui::rem_px(10.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(host_id) =
                                    this.project_popover.remote_browser.host_id.clone()
                                {
                                    this.browse_remote_directory(host_id, "~", true, cx);
                                }
                            }))
                            .child("~"),
                    )
                    .child({
                        let up_btn = div()
                            .id("remote-browser-up")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(theme.row_alt_bg())
                            .border_1()
                            .border_color(border_color)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .text_size(aera_ui::rem_px(10.5))
                            .text_color(if can_go_up {
                                theme.foreground
                            } else {
                                theme.gutter_foreground.alpha(0.5)
                            })
                            .child(render_icon(
                                Icon::ChevronLeft,
                                10.0,
                                if can_go_up {
                                    theme.foreground
                                } else {
                                    theme.gutter_foreground.alpha(0.5)
                                },
                            ))
                            .child("..");
                        if can_go_up {
                            up_btn
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(host_id) =
                                        this.project_popover.remote_browser.host_id.clone()
                                        && let Some(parent) = this
                                            .project_popover
                                            .remote_browser
                                            .current_dir
                                            .as_deref()
                                            .and_then(remote_posix_parent)
                                    {
                                        this.browse_remote_directory(host_id, &parent, true, cx);
                                    }
                                }))
                        } else {
                            up_btn
                        }
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(4.0))
                            .text_size(aera_ui::rem_px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(display_path),
                    )
                    .child(
                        div()
                            .id("remote-browser-refresh")
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_remote_folder_browser(cx);
                            }))
                            .child(render_icon(Icon::Refresh, 11.0, theme.gutter_foreground)),
                    )
                    .child(
                        div()
                            .id("remote-browser-close")
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_remote_folder_browser(cx);
                            }))
                            .child(render_icon(Icon::Close, 10.0, theme.gutter_foreground)),
                    ),
            )
            .child(if browser.connecting {
                div()
                    .w_full()
                    .py(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .child("Connecting to remote server...")
                    .into_any_element()
            } else if browser.loading {
                div()
                    .w_full()
                    .py(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .child("Loading folders...")
                    .into_any_element()
            } else if let Some(ref err) = browser.error {
                div()
                    .w_full()
                    .p(px(8.0))
                    .rounded(px(5.0))
                    .bg(theme.row_alt_bg())
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.5))
                            .line_height(aera_ui::rem_px(14.0))
                            .text_color(theme.diff_deleted_gutter)
                            .child(err.clone()),
                    )
                    .child(
                        div().flex().items_center().child(
                            div()
                                .id("remote-browser-go-home-on-err")
                                .px(px(7.0))
                                .py(px(3.0))
                                .rounded(px(4.0))
                                .bg(theme.panel_header_bg())
                                .border_1()
                                .border_color(border_color)
                                .text_size(aera_ui::rem_px(10.0))
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(host_id) =
                                        this.project_popover.remote_browser.host_id.clone()
                                    {
                                        this.browse_remote_directory(host_id, "~", true, cx);
                                    }
                                }))
                                .child("Go to ~"),
                        ),
                    )
                    .into_any_element()
            } else if browser.entries.is_empty() {
                div()
                    .w_full()
                    .py(px(14.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.gutter_foreground)
                            .child("No subfolders in this directory."),
                    )
                    .when(has_current_dir, |el| {
                        el.child(
                            div()
                                .id("remote-browser-open-empty-dir")
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(theme.accent.alpha(0.2))
                                .border_1()
                                .border_color(theme.accent.alpha(0.45))
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.accent.alpha(0.3)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(host_id) =
                                        this.project_popover.remote_browser.host_id.clone()
                                        && let Some(dir_to_open) =
                                            this.project_popover.remote_browser.current_dir.clone()
                                    {
                                        this.project_popover
                                            .remote_path_input
                                            .update(cx, |input, cx| input.set_value("", cx));
                                        this.open_remote_project(host_id, &dir_to_open, cx);
                                    }
                                }))
                                .child("Open This Folder"),
                        )
                    })
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("remote-browser-scroll")
                            .w_full()
                            .max_h(px(190.0))
                            .overflow_y_scroll()
                            .track_scroll(&browser.scroll_handle)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(browser.entries.iter().enumerate().map(|(ix, entry)| {
                                let entry_path: Arc<str> = Arc::from(entry.path.as_str());
                                let open_path = Arc::clone(&entry_path);

                                div()
                                    .id(("remote-browser-dir", ix))
                                    .w_full()
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.row_hover_bg()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(host_id) =
                                            this.project_popover.remote_browser.host_id.clone()
                                        {
                                            this.browse_remote_directory(
                                                host_id,
                                                &entry_path,
                                                true,
                                                cx,
                                            );
                                        }
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(render_icon(Icon::Folder, 12.0, theme.accent))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .text_color(theme.foreground)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(entry.name.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("remote-browser-open-dir", ix))
                                            .flex_shrink_0()
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(theme.row_alt_bg())
                                            .border_1()
                                            .border_color(border_color)
                                            .text_size(aera_ui::rem_px(10.0))
                                            .text_color(theme.foreground)
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(|s| s.bg(theme.accent.alpha(0.24)))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(host_id) = this
                                                    .project_popover
                                                    .remote_browser
                                                    .host_id
                                                    .clone()
                                                {
                                                    this.project_popover.remote_path_input.update(
                                                        cx,
                                                        |input, cx| {
                                                            input.set_value("", cx);
                                                        },
                                                    );
                                                    this.open_remote_project(
                                                        host_id, &open_path, cx,
                                                    );
                                                }
                                            }))
                                            .child("Open"),
                                    )
                            })),
                    )
                    .child(OverlayScrollbar::scroll(
                        "remote-browser-scrollbar",
                        browser.scroll_handle.clone(),
                        theme.foreground.alpha(0.30).into(),
                    ))
                    .into_any_element()
            })
            .when(
                has_current_dir
                    && !browser.connecting
                    && !browser.loading
                    && browser.error.is_none(),
                |card| {
                    let folder_count = browser.entries.len();
                    card.child(
                        div()
                            .w_full()
                            .pt(px(4.0))
                            .border_t_1()
                            .border_color(border_color.alpha(0.6))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(10.0))
                                    .text_color(theme.gutter_foreground)
                                    .child(if folder_count == 1 {
                                        SharedString::new_static("1 subfolder")
                                    } else {
                                        SharedString::from(format!("{folder_count} subfolders"))
                                    }),
                            )
                            .child(
                                div()
                                    .id("remote-browser-open-current")
                                    .px(px(7.0))
                                    .py(px(2.5))
                                    .rounded(px(4.0))
                                    .bg(theme.accent.alpha(0.20))
                                    .border_1()
                                    .border_color(theme.accent.alpha(0.45))
                                    .text_size(aera_ui::rem_px(10.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.accent.alpha(0.30)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(host_id) =
                                            this.project_popover.remote_browser.host_id.clone()
                                            && let Some(resolved_dir) = this
                                                .project_popover
                                                .remote_browser
                                                .current_dir
                                                .clone()
                                        {
                                            this.project_popover
                                                .remote_path_input
                                                .update(cx, |input, cx| input.set_value("", cx));
                                            this.open_remote_project(host_id, &resolved_dir, cx);
                                        }
                                    }))
                                    .child("Open Current Folder"),
                            ),
                    )
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::RemoteHostRecord;

    #[test]
    fn remote_posix_parent_handles_root_tilde_nested_and_trailing_slashes() {
        assert_eq!(remote_posix_parent("/"), None);
        assert_eq!(remote_posix_parent("~"), None);
        assert_eq!(remote_posix_parent(""), None);
        assert_eq!(remote_posix_parent("/home"), Some("/".to_string()));
        assert_eq!(remote_posix_parent("/home/"), Some("/".to_string()));
        assert_eq!(
            remote_posix_parent("/home/max/dev"),
            Some("/home/max".to_string())
        );
        assert_eq!(
            remote_posix_parent("/home/max/dev///"),
            Some("/home/max".to_string())
        );
        assert_eq!(remote_posix_parent("~/dev/app"), Some("~/dev".to_string()));
    }

    #[test]
    fn normalize_remote_browse_target_prefers_input_then_active_then_default_then_tilde() {
        assert_eq!(
            normalize_remote_browse_target(" /srv/app ", Some("~/dev"), Some("~/work")),
            "/srv/app"
        );
        assert_eq!(
            normalize_remote_browse_target("   ", Some(" /opt/repo "), Some("~/work")),
            "/opt/repo"
        );
        assert_eq!(
            normalize_remote_browse_target("", None, Some(" ~/work ")),
            "~/work"
        );
        assert_eq!(normalize_remote_browse_target("", None, Some("   ")), "~");
        assert_eq!(normalize_remote_browse_target("", None, None), "~");
    }

    #[test]
    fn format_remote_browser_path_collapses_home_prefix() {
        assert_eq!(
            format_remote_browser_path("/home/max", Some("/home/max/")),
            "~"
        );
        assert_eq!(
            format_remote_browser_path("/home/max/dev/aera", Some("/home/max")),
            "~/dev/aera"
        );
        assert_eq!(
            format_remote_browser_path("/home/maxwell/app", Some("/home/max")),
            "/home/maxwell/app"
        );
        assert_eq!(format_remote_browser_path("/srv/data", None), "/srv/data");
    }

    #[gpui::test]
    fn select_remote_host_and_toggle_browser_updates_state(cx: &mut gpui::TestAppContext) {
        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-remote-browser-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");

        let (app, mut cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            app.remote_hosts.push(RemoteHostRecord {
                id: "host-a".to_string(),
                name: "host-a".to_string(),
                ssh_target: "host-a".to_string(),
                port: None,
                identity_file: None,
                extra_ssh_args: Vec::new(),
                default_cwd: Some("/srv/a".to_string()),
                auto_sync_profiles: true,
                upload_binary_over_ssh: false,
                last_connected_at: None,
            });
            app.remote_hosts.push(RemoteHostRecord {
                id: "host-b".to_string(),
                name: "host-b".to_string(),
                ssh_target: "host-b".to_string(),
                port: None,
                identity_file: None,
                extra_ssh_args: Vec::new(),
                default_cwd: Some("/srv/b".to_string()),
                auto_sync_profiles: true,
                upload_binary_over_ssh: false,
                last_connected_at: None,
            });
            app.sync_remote_host_labels(cx);
            app
        });
        let cx = &mut cx;
        cx.run_until_parked();

        app.update(cx, |app, cx| {
            app.select_remote_host_in_popover("host-a".to_string(), cx);
            assert_eq!(
                app.project_popover.selected_host_id.as_deref(),
                Some("host-a")
            );
            assert_eq!(
                app.project_popover.remote_path_input.read(cx).value(),
                "/srv/a"
            );

            // Switching to host-b while browser is closed keeps explicit input if non-empty.
            app.select_remote_host_in_popover("host-b".to_string(), cx);
            assert_eq!(
                app.project_popover.selected_host_id.as_deref(),
                Some("host-b")
            );
            assert_eq!(
                app.project_popover.remote_path_input.read(cx).value(),
                "/srv/a"
            );

            // Clearing input and selecting host-b populates host-b's default_cwd.
            app.project_popover
                .remote_path_input
                .update(cx, |input, cx| input.set_value("", cx));
            app.select_remote_host_in_popover("host-b".to_string(), cx);
            assert_eq!(
                app.project_popover.remote_path_input.read(cx).value(),
                "/srv/b"
            );

            // Populate remote browser entries and verify popover opens & renders cleanly.
            app.project_popover.open = true;
            app.project_popover.tab = ProjectPopoverTab::Remote;
            app.project_popover.remote_browser.open = true;
            app.project_popover.remote_browser.host_id = Some("host-b".to_string());
            app.project_popover.remote_browser.current_dir = Some("/home/max/dev".to_string());
            app.project_popover.remote_browser.resolved_home = Some("/home/max".to_string());
            app.project_popover.remote_browser.entries = vec![RemoteDirEntry {
                name: "aera".to_string(),
                path: "/home/max/dev/aera".to_string(),
                is_dir: true,
                size: 0,
            }];
            cx.notify();
        });
        cx.run_until_parked();

        app.update(cx, |app, cx| {
            assert!(app.project_popover.remote_browser.open);
            // Closing the popover mid-load/connect must also close & invalidate the browser
            // so reopening does not render a stale empty folder state.
            let gen_before = app.project_popover.remote_browser.generation;
            app.project_popover.remote_browser.loading = true;
            app.project_popover.remote_browser.connecting = true;
            app.project_popover.remote_browser.entries.clear();
            app.close_project_popover(cx);
            assert!(!app.project_popover.open);
            assert!(!app.project_popover.remote_browser.open);
            assert!(!app.project_popover.remote_browser.loading);
            assert!(!app.project_popover.remote_browser.connecting);
            assert_ne!(app.project_popover.remote_browser.generation, gen_before);

            app.project_popover.remote_browser.reset();
            assert_eq!(
                app.project_popover.remote_browser.entries,
                Vec::<RemoteDirEntry>::new()
            );
            assert!(app.project_popover.remote_browser.current_dir.is_none());
        });
        cx.run_until_parked();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
