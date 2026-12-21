use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aera_multibuffer::{
    DisplayMap, MultiBuffer, MultiBufferEvent, MultiBufferTheme, MultiBufferView,
    ProjectSearchQuery, StreamedSearchHit, append_streamed_search_batch, search_project,
    update_project_search_files, update_streamed_search_files,
};
use aera_remote::client::RemoteHostClient;
use aera_remote::protocol::rpc::RpcRequest;
use aera_remote::protocol::stream::RemoteSearchStreamEvent;
use aera_ui::TextInput;
use aera_ui::text_input::{Down, Newline, Submit, Up};
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Styled, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px, rgba,
};

use crate::app::AeraApp;
use crate::content::PanelContent;
use crate::icons::Icon;
use crate::layout::PanelId;
use crate::project_backend::{ProjectBackend, path_to_remote_string};
use crate::remote_acp::{spawn_detached_on_tokio, spawn_on_tokio};
use crate::widgets::IconButton;

pub struct GlobalSearchState {
    pub active: bool,
    pub query: ProjectSearchQuery,
    pub show_filters: bool,
    pub is_searching: bool,
    pub is_truncated: bool,
    pub has_executed: bool,
    pub total_files_matched: usize,
    pub regex_error: Option<String>,
    pub view: Entity<MultiBufferView>,
    pub query_input: Entity<TextInput>,
    pub include_input: Entity<TextInput>,
    pub exclude_input: Entity<TextInput>,
    pub search_seq: u64,
    pub last_submitted_query: Option<ProjectSearchQuery>,
    pub search_task: Option<Task<()>>,
    pub active_remote_search: Option<(Arc<RemoteHostClient>, u64, u64)>,
    _subscriptions: Vec<Subscription>,
}

impl Drop for GlobalSearchState {
    fn drop(&mut self) {
        self.cancel_active_remote_search();
    }
}

impl std::fmt::Debug for GlobalSearchState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalSearchState")
            .field("active", &self.active)
            .field("query", &self.query)
            .field("is_searching", &self.is_searching)
            .field("total_files_matched", &self.total_files_matched)
            .finish_non_exhaustive()
    }
}

impl GlobalSearchState {
    pub fn new(
        panel_id: PanelId,
        mb_theme: Arc<MultiBufferTheme>,
        cx: &mut Context<AeraApp>,
    ) -> Self {
        let dm = Arc::new(DisplayMap::new(MultiBuffer::new()));
        let view = cx.new(|cx| {
            MultiBufferView::new(dm, mb_theme, cx)
                .with_inline_quote_enabled(true)
                .with_file_icon_painter(Some(std::sync::Arc::new(aera_file_icons::paint_file_icon)))
        });
        let query_input = cx.new(|cx| TextInput::new("Find in project...", cx).with_compact(true));
        let include_input =
            cx.new(|cx| TextInput::new("Include (e.g. *.rs, src/*)", cx).with_compact(true));
        let exclude_input =
            cx.new(|cx| TextInput::new("Exclude (e.g. *.lock)", cx).with_compact(true));

        let idx = panel_id.index();
        let mut last_q_rev = query_input.read(cx).content_revision();
        let sub_q = cx.observe(&query_input, move |this: &mut AeraApp, ent, cx| {
            let rev = ent.read(cx).content_revision();
            if rev == last_q_rev {
                return;
            }
            last_q_rev = rev;
            let Some(gs) = this.slots[idx].global_search.as_mut() else {
                return;
            };
            let text = gs.query_input.read(cx).value().to_string();
            if gs.query.query != text {
                gs.query.query = text;
                gs.has_executed = false;
                if gs.active {
                    this.trigger_global_search(panel_id, 150, cx);
                }
            }
        });
        let mut last_inc_rev = include_input.read(cx).content_revision();
        let sub_inc = cx.observe(&include_input, move |this: &mut AeraApp, ent, cx| {
            let rev = ent.read(cx).content_revision();
            if rev == last_inc_rev {
                return;
            }
            last_inc_rev = rev;
            let Some(gs) = this.slots[idx].global_search.as_mut() else {
                return;
            };
            let text = gs.include_input.read(cx).value().to_string();
            if gs.query.include_pattern != text {
                gs.query.include_pattern = text;
                if gs.active && !gs.query.is_empty() {
                    this.trigger_global_search(panel_id, 200, cx);
                }
            }
        });
        let mut last_exc_rev = exclude_input.read(cx).content_revision();
        let sub_exc = cx.observe(&exclude_input, move |this: &mut AeraApp, ent, cx| {
            let rev = ent.read(cx).content_revision();
            if rev == last_exc_rev {
                return;
            }
            last_exc_rev = rev;
            let Some(gs) = this.slots[idx].global_search.as_mut() else {
                return;
            };
            let text = gs.exclude_input.read(cx).value().to_string();
            if gs.query.exclude_pattern != text {
                gs.query.exclude_pattern = text;
                if gs.active && !gs.query.is_empty() {
                    this.trigger_global_search(panel_id, 200, cx);
                }
            }
        });
        let sub_view = cx.observe(&view, |_, _, cx| cx.notify());
        let sub_events = cx.subscribe(
            &view,
            move |this: &mut AeraApp, mb_ent, ev: &MultiBufferEvent, cx| match ev {
                MultiBufferEvent::InlineQuoteRequested { .. } => {
                    this.handle_multibuffer_inline_quote(&mb_ent, ev, cx);
                }
                MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                    this.handle_multibuffer_slots_removed(ids, cx);
                }
                MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                    this.handle_multibuffer_slots_remapped(remapped, cx);
                }
                MultiBufferEvent::PreviewMarkdownRequested(path) => {
                    this.open_markdown_preview_by_rel_path_in_panel(panel_id, path, cx);
                }
                MultiBufferEvent::CloseFileRequested(_)
                | MultiBufferEvent::Edited { .. }
                | MultiBufferEvent::ExcerptExpanded
                | MultiBufferEvent::SaveRequested => {}
            },
        );

        Self {
            active: false,
            query: ProjectSearchQuery::default(),
            show_filters: false,
            is_searching: false,
            is_truncated: false,
            has_executed: false,
            total_files_matched: 0,
            regex_error: None,
            view,
            query_input,
            include_input,
            exclude_input,
            search_seq: 0,
            last_submitted_query: None,
            search_task: None,
            active_remote_search: None,
            _subscriptions: vec![sub_q, sub_inc, sub_exc, sub_view, sub_events],
        }
    }

    pub(crate) fn cancel_active_remote_search(&mut self) {
        if let Some((client, req_id, stream_id)) = self.active_remote_search.take() {
            let _ = spawn_detached_on_tokio(async move {
                client.cancel_search(req_id, stream_id).await;
            });
        }
    }
}

fn build_remote_search_rpc(
    root: &std::path::Path,
    query: &ProjectSearchQuery,
    update_paths: Option<Vec<String>>,
) -> RpcRequest {
    RpcRequest::ProjectSearch {
        root: path_to_remote_string(root),
        query: query.query.clone(),
        case_sensitive: query.case_sensitive,
        whole_word: query.whole_word,
        is_regex: query.is_regex,
        include_pattern: query.include_pattern.clone(),
        exclude_pattern: query.exclude_pattern.clone(),
        context_lines: query.context_lines,
        max_file_size: query.max_file_size,
        max_matches: query.max_matches,
        update_paths,
    }
}

impl AeraApp {
    pub(crate) fn effective_search_root(&self) -> Option<PathBuf> {
        self.repo_root
            .clone()
            .or_else(|| self.resolved_remote_project_root().map(PathBuf::from))
            .or_else(|| self.project_path.clone())
    }

    pub(crate) fn focused_or_first_editor_panel(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> PanelId {
        for id in PanelId::ALL {
            if let Some(gs) = &self.slots[id.index()].global_search
                && gs.active
                && (gs.query_input.focus_handle(cx).is_focused(window)
                    || gs.include_input.focus_handle(cx).is_focused(window)
                    || gs.exclude_input.focus_handle(cx).is_focused(window)
                    || gs.view.focus_handle(cx).is_focused(window))
            {
                return id;
            }
            if let Some(preview) = &self.slots[id.index()].markdown_preview
                && self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
                && preview.view.read(cx).is_focused(window)
            {
                return id;
            }
            if let Some(editor) = &self.slots[id.index()].editor
                && self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
                && editor.focus_handle(cx).is_focused(window)
            {
                return id;
            }
        }
        self.target_editor_panel(cx)
    }

    pub(crate) fn toggle_global_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel_id = self.focused_or_first_editor_panel(window, cx);
        let is_query_focused = self.slots[panel_id.index()]
            .global_search
            .as_ref()
            .is_some_and(|gs| gs.active && gs.query_input.focus_handle(cx).is_focused(window));
        if is_query_focused {
            self.close_global_search(panel_id, window, cx);
            return;
        }
        self.open_global_search(panel_id, window, cx);
    }

    pub(crate) fn open_global_search(
        &mut self,
        panel_id: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel_id = if self.workspace.panel(panel_id).content == Some(PanelContent::Editor) {
            if !self.workspace.panel(panel_id).visible {
                self.workspace.toggle(panel_id);
                self.workspace.save();
            }
            panel_id
        } else {
            self.ensure_editor_panel_visible(cx)
        };

        let selected = self.slots[panel_id.index()]
            .editor
            .as_ref()
            .and_then(|panel| {
                let text = panel.read(cx).selected_text();
                let trimmed = text.trim();
                if !trimmed.is_empty() && !trimmed.contains('\n') && trimmed.len() <= 200 {
                    Some(trimmed.to_string())
                } else {
                    None
                }
            });

        let idx = panel_id.index();
        if self.slots[idx].global_search.is_none() {
            let state = GlobalSearchState::new(panel_id, self.multibuffer_theme.clone(), cx);
            self.slots[idx].global_search = Some(state);
        }

        let Some(gs) = self.slots[idx].global_search.as_mut() else {
            return;
        };
        gs.active = true;
        let query_input = gs.query_input.clone();
        if let Some(sel) = selected {
            gs.query.query.clone_from(&sel);
            query_input.update(cx, |input, cx| {
                input.set_value(sel, cx);
                input.select_all_text(cx);
            });
            self.trigger_global_search(panel_id, 0, cx);
        } else {
            query_input.update(cx, |input, cx| {
                input.select_all_text(cx);
            });
        }
        let focus = query_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn detach_global_search_inline_quotes(
        &mut self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.slots[panel_id.index()]
            .global_search
            .as_ref()
            .map(|gs| gs.view.clone())
        else {
            return;
        };
        let removed_ids: Vec<u64> = view.update(cx, |v, cx| {
            let ids: Vec<u64> = v.inline_quote_slots.iter().map(|s| s.block.id).collect();
            v.clear_inline_quote_slots(cx);
            ids
        });
        if !removed_ids.is_empty() {
            self.handle_multibuffer_slots_removed(&removed_ids, cx);
        }
    }

    pub(crate) fn close_global_search(
        &mut self,
        panel_id: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.detach_global_search_inline_quotes(panel_id, cx);
        if let Some(gs) = self.slots[panel_id.index()].global_search.as_mut() {
            gs.cancel_active_remote_search();
            gs.active = false;
            gs.is_searching = false;
            gs.search_seq = gs.search_seq.wrapping_add(1);
            gs.search_task = None;
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(crate) fn trigger_global_search(
        &mut self,
        panel_id: PanelId,
        delay_ms: u64,
        cx: &mut Context<Self>,
    ) {
        self.trigger_global_search_with_jump(panel_id, delay_ms, true, cx);
    }

    pub(crate) fn refresh_global_search_full(&mut self, panel_id: PanelId, cx: &mut Context<Self>) {
        self.trigger_global_search_with_jump(panel_id, 150, false, cx);
    }

    pub(crate) fn refresh_global_search_files(
        &mut self,
        panel_id: PanelId,
        changed_paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if changed_paths.is_empty() {
            return;
        }
        let Some(root) = self.effective_search_root() else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        let idx = panel_id.index();
        let Some(gs) = self.slots[idx].global_search.as_mut() else {
            return;
        };
        if !gs.active || gs.query.is_empty() || gs.is_searching {
            return;
        }
        gs.cancel_active_remote_search();
        gs.search_seq = gs.search_seq.wrapping_add(1);
        let seq = gs.search_seq;
        let query = gs.query.clone();
        let existing_mb = (*gs.view.read(cx).display_map.multi_buffer).clone();

        let task = cx.spawn(async move |this, cx| {
            let output = match backend {
                ProjectBackend::Local(_) => {
                    cx.background_executor()
                        .spawn(async move {
                            update_project_search_files(&root, &existing_mb, &changed_paths, &query)
                        })
                        .await
                }
                ProjectBackend::Remote(remote) => {
                    let req = build_remote_search_rpc(&root, &query, Some(changed_paths.clone()));
                    let client = Arc::clone(&remote.client);
                    let Ok(Ok((req_id, stream_id, rx))) =
                        spawn_on_tokio(async move { client.project_search_stream(req).await })
                            .await
                    else {
                        return;
                    };
                    let mut still_valid = false;
                    let _ = this.update(cx, |app, _| {
                        if let Some(gs) = app.slots[idx].global_search.as_mut()
                            && gs.search_seq == seq
                            && gs.active
                        {
                            gs.active_remote_search =
                                Some((Arc::clone(&remote.client), req_id, stream_id));
                            still_valid = true;
                        }
                    });
                    if !still_valid {
                        let client = Arc::clone(&remote.client);
                        let _ = spawn_detached_on_tokio(async move {
                            client.cancel_search(req_id, stream_id).await;
                        });
                        return;
                    }

                    let mut hits = Vec::new();
                    let mut total_searched = 0usize;
                    let mut is_truncated = false;
                    let mut regex_error = None;
                    while let Ok(ev) = rx.recv().await {
                        match ev {
                            RemoteSearchStreamEvent::Batch {
                                files,
                                files_searched,
                            } => {
                                total_searched += files_searched;
                                for f in files {
                                    hits.push(StreamedSearchHit {
                                        rel_path: f.rel_path,
                                        text: f.text,
                                        ranges: f
                                            .ranges
                                            .into_iter()
                                            .map(|r| r.start_line..r.end_line)
                                            .collect(),
                                    });
                                }
                            }
                            RemoteSearchStreamEvent::Done {
                                total_files_searched,
                                is_truncated: trunc,
                                regex_error: err,
                                ..
                            } => {
                                total_searched = total_files_searched;
                                is_truncated = trunc;
                                regex_error = err;
                                break;
                            }
                        }
                    }
                    cx.background_executor()
                        .spawn(async move {
                            update_streamed_search_files(
                                &existing_mb,
                                &changed_paths,
                                hits,
                                &query,
                                total_searched,
                                is_truncated,
                                regex_error,
                            )
                        })
                        .await
                }
            };

            let _ = this.update(cx, |app, cx| {
                let Some(gs) = app.slots[idx].global_search.as_mut() else {
                    return;
                };
                if gs.search_seq != seq || !gs.active {
                    return;
                }
                gs.active_remote_search = None;
                gs.has_executed = true;
                gs.is_truncated = output.is_truncated;
                gs.total_files_matched = output.total_files_matched;
                gs.regex_error = output.regex_error;
                let view = gs.view.clone();
                view.update(cx, |v, cx| {
                    v.update_display_map_preserving_state(output.display_map, cx);
                    v.set_external_search_results(output.matches, false, cx);
                });
                cx.notify();
            });
        });
        if let Some(gs) = self.slots[idx].global_search.as_mut() {
            gs.search_task = Some(task);
        }
    }

    fn trigger_global_search_with_jump(
        &mut self,
        panel_id: PanelId,
        delay_ms: u64,
        jump_to_first: bool,
        cx: &mut Context<Self>,
    ) {
        let idx = panel_id.index();
        let Some(gs) = self.slots[idx].global_search.as_mut() else {
            return;
        };
        gs.cancel_active_remote_search();
        gs.search_seq = gs.search_seq.wrapping_add(1);
        let seq = gs.search_seq;

        if gs.query.is_empty() {
            gs.is_searching = false;
            gs.is_truncated = false;
            gs.has_executed = false;
            gs.total_files_matched = 0;
            gs.regex_error = None;
            gs.last_submitted_query = None;
            gs.search_task = None;
            let view = gs.view.clone();
            let empty_dm = Arc::new(DisplayMap::new(MultiBuffer::new()));
            view.update(cx, |v, cx| {
                v.reset_display_map(empty_dm, cx);
                v.set_external_search_results(Vec::new(), false, cx);
            });
            cx.notify();
            return;
        }

        let Some(root) = self.effective_search_root() else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };

        let Some(gs) = self.slots[idx].global_search.as_mut() else {
            return;
        };
        let query = gs.query.clone();
        gs.is_searching = true;
        gs.regex_error = None;
        cx.notify();

        let task = cx.spawn(async move |this, cx| {
            if delay_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
            }
            match backend {
                ProjectBackend::Local(_) => {
                    let q_clone = query.clone();
                    let output = cx
                        .background_executor()
                        .spawn(async move { search_project(&root, &q_clone) })
                        .await;

                    let _ = this.update(cx, |app, cx| {
                        let Some(gs) = app.slots[idx].global_search.as_mut() else {
                            return;
                        };
                        if gs.search_seq != seq || !gs.active {
                            return;
                        }
                        gs.is_searching = false;
                        gs.has_executed = true;
                        gs.is_truncated = output.is_truncated;
                        gs.total_files_matched = output.total_files_matched;
                        gs.regex_error = output.regex_error;
                        gs.last_submitted_query = Some(query);

                        let view = gs.view.clone();
                        view.update(cx, |v, cx| {
                            if jump_to_first {
                                v.reset_display_map(output.display_map, cx);
                            } else {
                                v.update_display_map_preserving_state(output.display_map, cx);
                            }
                            v.set_external_search_results(output.matches, jump_to_first, cx);
                        });
                        cx.notify();
                    });
                }
                ProjectBackend::Remote(remote) => {
                    let req = build_remote_search_rpc(&root, &query, None);
                    let client = Arc::clone(&remote.client);
                    let stream_res =
                        spawn_on_tokio(async move { client.project_search_stream(req).await })
                            .await;
                    let Ok(Ok((req_id, stream_id, rx))) = stream_res else {
                        let _ = this.update(cx, |app, cx| {
                            if let Some(gs) = app.slots[idx].global_search.as_mut()
                                && gs.search_seq == seq
                            {
                                gs.is_searching = false;
                                gs.has_executed = true;
                                cx.notify();
                            }
                        });
                        return;
                    };

                    let mut still_valid = false;
                    let _ = this.update(cx, |app, _| {
                        if let Some(gs) = app.slots[idx].global_search.as_mut()
                            && gs.search_seq == seq
                            && gs.active
                        {
                            gs.active_remote_search =
                                Some((Arc::clone(&remote.client), req_id, stream_id));
                            still_valid = true;
                        }
                    });
                    if !still_valid {
                        let client = Arc::clone(&remote.client);
                        let _ = spawn_detached_on_tokio(async move {
                            client.cancel_search(req_id, stream_id).await;
                        });
                        return;
                    }

                    let mut accumulated_mb: Option<MultiBuffer> = None;
                    let mut total_searched = 0usize;
                    let mut is_first_batch = true;
                    let mut saw_done = false;

                    while let Ok(ev) = rx.recv().await {
                        match ev {
                            RemoteSearchStreamEvent::Batch {
                                files,
                                files_searched,
                            } => {
                                total_searched += files_searched;
                                if files.is_empty() {
                                    continue;
                                }
                                let hits: Vec<StreamedSearchHit> = files
                                    .into_iter()
                                    .map(|f| StreamedSearchHit {
                                        rel_path: f.rel_path,
                                        text: f.text,
                                        ranges: f
                                            .ranges
                                            .into_iter()
                                            .map(|r| r.start_line..r.end_line)
                                            .collect(),
                                    })
                                    .collect();
                                let prev_mb = accumulated_mb.take();
                                let q_clone = query.clone();
                                let output = cx
                                    .background_executor()
                                    .spawn(async move {
                                        append_streamed_search_batch(
                                            prev_mb.as_ref(),
                                            hits,
                                            &q_clone,
                                            total_searched,
                                            false,
                                            None,
                                        )
                                    })
                                    .await;
                                accumulated_mb = Some((*output.display_map.multi_buffer).clone());
                                let should_jump = jump_to_first && is_first_batch;
                                is_first_batch = false;

                                let mut keep_going = false;
                                let _ = this.update(cx, |app, cx| {
                                    let Some(gs) = app.slots[idx].global_search.as_mut() else {
                                        return;
                                    };
                                    if gs.search_seq != seq || !gs.active {
                                        return;
                                    }
                                    keep_going = true;
                                    gs.has_executed = true;
                                    gs.is_truncated = output.is_truncated;
                                    gs.total_files_matched = output.total_files_matched;
                                    gs.regex_error.clone_from(&output.regex_error);
                                    gs.last_submitted_query = Some(query.clone());
                                    let view = gs.view.clone();
                                    view.update(cx, |v, cx| {
                                        if should_jump {
                                            v.reset_display_map(output.display_map, cx);
                                        } else {
                                            v.update_display_map_preserving_state(
                                                output.display_map,
                                                cx,
                                            );
                                        }
                                        v.set_external_search_results(
                                            output.matches,
                                            should_jump,
                                            cx,
                                        );
                                    });
                                    cx.notify();
                                });
                                if !keep_going {
                                    return;
                                }
                            }
                            RemoteSearchStreamEvent::Done {
                                total_files_matched: _,
                                total_files_searched: _,
                                is_truncated,
                                regex_error,
                            } => {
                                saw_done = true;
                                let has_no_results = accumulated_mb.is_none();
                                let q_clone = query.clone();
                                let _ = this.update(cx, |app, cx| {
                                    let Some(gs) = app.slots[idx].global_search.as_mut() else {
                                        return;
                                    };
                                    if gs.search_seq != seq || !gs.active {
                                        return;
                                    }
                                    gs.active_remote_search = None;
                                    gs.is_searching = false;
                                    gs.has_executed = true;
                                    gs.is_truncated |= is_truncated;
                                    gs.regex_error = regex_error;
                                    gs.last_submitted_query = Some(q_clone);
                                    if has_no_results {
                                        gs.total_files_matched = 0;
                                        let empty_dm =
                                            Arc::new(DisplayMap::new(MultiBuffer::new()));
                                        let view = gs.view.clone();
                                        view.update(cx, |v, cx| {
                                            v.reset_display_map(empty_dm, cx);
                                            v.set_external_search_results(Vec::new(), false, cx);
                                        });
                                    }
                                    cx.notify();
                                });
                                break;
                            }
                        }
                    }

                    if !saw_done {
                        let _ = this.update(cx, |app, cx| {
                            if let Some(gs) = app.slots[idx].global_search.as_mut()
                                && gs.search_seq == seq
                            {
                                gs.active_remote_search = None;
                                gs.is_searching = false;
                                gs.has_executed = true;
                                cx.notify();
                            }
                        });
                    }
                }
            }
        });
        if let Some(gs) = self.slots[idx].global_search.as_mut() {
            gs.search_task = Some(task);
        }
    }

    fn handle_global_search_submit(
        &mut self,
        panel_id: PanelId,
        forward: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(gs) = self.slots[panel_id.index()].global_search.as_ref() else {
            return;
        };
        if gs.query.is_empty() {
            return;
        }
        let (total, _) = gs.view.read(cx).search_match_status();
        if gs.last_submitted_query.as_ref() == Some(&gs.query) && total > 0 {
            gs.view.update(cx, |v, cx| v.step_search_match(forward, cx));
        } else {
            self.trigger_global_search(panel_id, 0, cx);
        }
    }

    pub(crate) fn render_global_search_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let idx = panel_id.index();
        let Some(gs) = self.slots[idx].global_search.as_ref() else {
            return div().into_any_element();
        };
        let (total, current) = gs.view.read(cx).search_match_status();
        let all_collapsed = gs.view.read(cx).are_all_collapsed();
        let collapse_color = if all_collapsed {
            theme.accent
        } else {
            theme.gutter_foreground
        };

        let count_text = if gs.query.is_empty() {
            String::new()
        } else if gs.is_searching {
            "…".to_string()
        } else if total == 0 {
            if gs.has_executed {
                "0/0".to_string()
            } else {
                String::new()
            }
        } else {
            let cur = current.map_or(0, |i| i + 1);
            let plus = if gs.is_truncated { "+" } else { "" };
            format!("{cur}/{total}{plus}")
        };

        let toggle_btn = |id: &'static str, label: &'static str, active: bool| {
            let fg = if active {
                theme.accent
            } else {
                theme.gutter_foreground
            };
            let bg = if active {
                rgba(0xf59e0b26).into()
            } else {
                gpui::transparent_black()
            };
            div()
                .id((id, idx))
                .px(px(4.0))
                .py(px(1.0))
                .rounded(px(3.0))
                .cursor_pointer()
                .bg(bg)
                .text_size(aera_ui::rem_px(10.5))
                .text_color(fg)
                .hover(|s| s.bg(theme.current_line_background))
                .child(label)
        };

        let nav_btn = |id: &'static str, label: &'static str, enabled: bool| {
            div()
                .id((id, idx))
                .w(px(22.0))
                .h(px(22.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .text_size(aera_ui::rem_px(11.5))
                .text_color(theme.gutter_foreground)
                .when(enabled, |d| {
                    d.cursor_pointer().hover(|s| {
                        s.bg(theme.current_line_background)
                            .text_color(theme.foreground)
                    })
                })
                .when(!enabled, |d| d.opacity(0.35))
                .child(label)
        };

        let view_handle = gs.view.clone();
        let has_matches = total > 0;
        let has_files = gs.total_files_matched > 0;

        div()
            .id(("project-search-header-bar", idx))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .capture_action(cx.listener(move |this, _: &Up, _, cx| {
                if let Some(gs) = &this.slots[idx].global_search {
                    gs.view.update(cx, |v, cx| v.step_search_match(false, cx));
                }
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(move |this, _: &Down, _, cx| {
                if let Some(gs) = &this.slots[idx].global_search {
                    gs.view.update(cx, |v, cx| v.step_search_match(true, cx));
                }
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(move |this, _: &Submit, _, cx| {
                this.handle_global_search_submit(panel_id, true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(move |this, _: &Newline, _, cx| {
                this.handle_global_search_submit(panel_id, false, cx);
                cx.stop_propagation();
            }))
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    this.close_global_search(panel_id, window, cx);
                    cx.stop_propagation();
                } else if (aera_ui::is_primary_modifier(&ev.keystroke.modifiers)
                    && ev.keystroke.key == "g")
                    || (!ev.keystroke.modifiers.platform
                        && !ev.keystroke.modifiers.control
                        && !ev.keystroke.modifiers.alt
                        && ev.keystroke.key == "f3")
                {
                    if let Some(gs) = &this.slots[idx].global_search {
                        gs.view.update(cx, |v, cx| {
                            v.step_search_match(!ev.keystroke.modifiers.shift, cx);
                        });
                    }
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .px(px(6.0))
                    .rounded(px(5.0))
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.header_border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(gs.query_input.clone()),
                    )
                    .child(
                        toggle_btn("gs-case", "Aa", gs.query.case_sensitive).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(gs) = this.slots[idx].global_search.as_mut() {
                                    gs.query.case_sensitive = !gs.query.case_sensitive;
                                }
                                this.trigger_global_search(panel_id, 0, cx);
                            }),
                        ),
                    )
                    .child(
                        toggle_btn("gs-word", "ab", gs.query.whole_word).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(gs) = this.slots[idx].global_search.as_mut() {
                                    gs.query.whole_word = !gs.query.whole_word;
                                }
                                this.trigger_global_search(panel_id, 0, cx);
                            }),
                        ),
                    )
                    .child(
                        toggle_btn("gs-regex", ".*", gs.query.is_regex).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(gs) = this.slots[idx].global_search.as_mut() {
                                    gs.query.is_regex = !gs.query.is_regex;
                                }
                                this.trigger_global_search(panel_id, 0, cx);
                            }),
                        ),
                    )
                    .child(
                        toggle_btn("gs-filters", "Files", gs.show_filters).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(gs) = this.slots[idx].global_search.as_mut() {
                                    gs.show_filters = !gs.show_filters;
                                }
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .w(px(64.0))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_size(aera_ui::rem_px(11.0))
                    .text_color(theme.gutter_foreground)
                    .text_right()
                    .child(count_text),
            )
            .child(nav_btn("gs-prev", "↑", has_matches).when(has_matches, |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(gs) = &this.slots[idx].global_search {
                            gs.view.update(cx, |v, cx| v.step_search_match(false, cx));
                        }
                    }),
                )
            }))
            .child(nav_btn("gs-next", "↓", has_matches).when(has_matches, |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(gs) = &this.slots[idx].global_search {
                            gs.view.update(cx, |v, cx| v.step_search_match(true, cx));
                        }
                    }),
                )
            }))
            .child(
                div()
                    .w(px(22.0))
                    .h(px(22.0))
                    .flex_shrink_0()
                    .when(!has_files, |d| d.opacity(0.35))
                    .child(
                        IconButton::new(
                            ("global-search-collapse-all", idx),
                            Icon::ChevronsUpDown,
                            collapse_color,
                            theme,
                            cx.listener(move |this, _, _, cx| {
                                if this.slots[idx]
                                    .global_search
                                    .as_ref()
                                    .is_some_and(|gs| gs.total_files_matched > 0)
                                {
                                    view_handle.update(cx, MultiBufferView::toggle_collapse_all);
                                }
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    ),
            )
            .child(
                div()
                    .id(("gs-close", idx))
                    .w(px(22.0))
                    .h(px(22.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_size(aera_ui::rem_px(11.5))
                    .text_color(theme.gutter_foreground)
                    .hover(|s| {
                        s.bg(theme.current_line_background)
                            .text_color(theme.foreground)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.close_global_search(panel_id, window, cx);
                        }),
                    )
                    .child("✕"),
            )
            .into_any_element()
    }

    pub(crate) fn render_global_search_body(
        &self,
        panel_id: PanelId,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let Some(gs) = self.slots[panel_id.index()].global_search.as_ref() else {
            return div().into_any_element();
        };

        let body_content = if gs.has_executed
            && gs.total_files_matched == 0
            && !gs.is_searching
            && !gs.query.is_empty()
            && gs.regex_error.is_none()
        {
            div()
                .flex_1()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(aera_ui::rem_px(13.0))
                .text_color(theme.gutter_foreground)
                .child(format!("No matches found for \"{}\"", gs.query.query))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .size_full()
                .child(gs.view.clone())
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .when(gs.show_filters || gs.regex_error.is_some(), |d| {
                d.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .px(px(12.0))
                        .py(px(6.0))
                        .bg(theme.header_background)
                        .border_b_1()
                        .border_color(theme.header_border)
                        .when(gs.show_filters, |bar| {
                            bar.child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h(px(22.0))
                                            .flex()
                                            .items_center()
                                            .px(px(6.0))
                                            .rounded(px(5.0))
                                            .bg(theme.background)
                                            .border_1()
                                            .border_color(theme.header_border)
                                            .child(gs.include_input.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h(px(22.0))
                                            .flex()
                                            .items_center()
                                            .px(px(6.0))
                                            .rounded(px(5.0))
                                            .bg(theme.background)
                                            .border_1()
                                            .border_color(theme.header_border)
                                            .child(gs.exclude_input.clone()),
                                    ),
                            )
                        })
                        .when_some(gs.regex_error.clone(), |bar, err| {
                            bar.child(
                                div()
                                    .text_size(aera_ui::rem_px(11.0))
                                    .text_color(rgba(0xf38ba8ff))
                                    .child(format!("Invalid regex: {err}")),
                            )
                        }),
                )
            })
            .child(body_content)
            .into_any_element()
    }
}
