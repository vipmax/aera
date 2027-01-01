use super::*;

fn load_offloaded_fallback_diffs(
    hash: &str,
    loader: &crate::agent_panel::LoadToolBlobFn,
) -> Vec<crate::model::ToolDiff> {
    loader(hash)
        .and_then(|raw| serde_json::from_str::<crate::model::OffloadedToolBody>(&raw).ok())
        .map_or_else(Vec::new, |body| body.diffs)
}

impl ChatView {
    pub fn with_turn_diff_backend(mut self, backend: Option<Arc<dyn TurnDiffBackend>>) -> Self {
        self.turn_diff.backend = backend;
        self
    }

    pub fn set_turn_diff_backend(
        &mut self,
        backend: Option<Arc<dyn TurnDiffBackend>>,
        cx: &mut Context<Self>,
    ) {
        self.turn_diff.backend = backend;
        if self.turn_diff.backend.is_none() {
            self.turn_diff.active_snapshot = None;
            self.turn_diff.live_in_flight = false;
            self.turn_diff.live_pending = false;
            self.turn_diff.live_diff_task = None;
        }
        cx.notify();
    }

    pub(crate) fn schedule_live_turn_diff(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_streaming {
            return;
        }
        let Some(backend) = self.turn_diff.backend.clone() else {
            return;
        };
        let Some((turn_id, dir, snapshot)) = self.turn_diff.active_snapshot.as_ref() else {
            return;
        };
        if !self.model.turn_has_mutating_tool_calls(*turn_id)
            && !self.turn_diff.saw_fs_change_in_turn
        {
            return;
        }
        if self.turn_diff.live_in_flight {
            self.turn_diff.live_pending = true;
            return;
        }
        self.turn_diff.live_in_flight = true;
        let turn_id = *turn_id;
        let dir = dir.clone();
        let snapshot = snapshot.clone();
        let diff_gen = self.turn_diff.generation;

        self.turn_diff.live_diff_task = Some(cx.spawn(async move |this, cx| {
            let summary = cx
                .background_executor()
                .spawn(async move { backend.compute_summary(&dir, &snapshot) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.turn_diff.live_in_flight = false;
                if view.turn_diff.generation == diff_gen
                    && view.model.is_streaming
                    && view.model.active_streaming_turn_id() == Some(turn_id)
                {
                    let ops = if let Some(sum) = summary {
                        view.model.upsert_edited_files_for_turn(turn_id, sum)
                    } else {
                        view.model.remove_edited_files_for_turn(turn_id)
                    };
                    if !ops.is_empty() {
                        view.apply_ops(ops);
                        view.emit_live_review_update(turn_id, cx);
                        cx.notify();
                    }
                }
                if view.turn_diff.live_pending {
                    view.turn_diff.live_pending = false;
                    view.schedule_live_turn_diff(cx);
                }
            });
        }));
    }

    pub(crate) fn finalize_turn_diff(
        &mut self,
        prev_turn: Option<i32>,
        drain_queue: bool,
        cx: &mut Context<Self>,
    ) {
        self.finalize_turn_diff_with_attention(prev_turn, drain_queue, drain_queue, cx);
    }

    pub(crate) fn finalize_turn_diff_with_attention(
        &mut self,
        prev_turn: Option<i32>,
        drain_queue: bool,
        notify_on_idle: bool,
        cx: &mut Context<Self>,
    ) {
        self.turn_diff.live_in_flight = false;
        self.turn_diff.live_pending = false;
        self.turn_diff.live_diff_task = None;
        self.turn_diff.generation = self.turn_diff.generation.wrapping_add(1);
        let diff_gen = self.turn_diff.generation;

        let snapshot_entry = self.turn_diff.active_snapshot.take();
        let saw_fs_change = std::mem::take(&mut self.turn_diff.saw_fs_change_in_turn);
        if let Some(backend) = self.turn_diff.backend.clone()
            && let Some(turn_id) = prev_turn
            && (self.model.turn_has_mutating_tool_calls(turn_id) || saw_fs_change)
        {
            if let Some((snap_turn, dir, snapshot)) =
                snapshot_entry.filter(|(t, _, _)| *t == turn_id)
            {
                self.turn_diff.finalizing = drain_queue;
                self.turn_diff.turn_diff_task = Some(cx.spawn(async move |this, cx| {
                    let computed = cx
                        .background_executor()
                        .spawn(async move { backend.compute_summary(&dir, &snapshot) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.turn_diff.turn_diff_task = None;
                        view.turn_diff.finalizing = false;
                        if view.turn_diff.generation == diff_gen {
                            let ops = if let Some(summary) = computed {
                                view.model.upsert_edited_files_for_turn(snap_turn, summary)
                            } else {
                                view.model.remove_edited_files_for_turn(snap_turn)
                            };
                            if !ops.is_empty() {
                                view.apply_ops(ops);
                                view.emit_live_review_update(snap_turn, cx);
                            }
                        }
                        if drain_queue {
                            let dispatched = view.dispatch_next_queued_if_ready(cx);
                            if !dispatched {
                                if !view.queue.queued_prompts.is_empty() {
                                    view.remeasure_composer_row();
                                }
                                if notify_on_idle
                                    && view.turn_diff.generation == diff_gen
                                    && !view.model.is_streaming
                                {
                                    cx.emit(AgentAttentionRequested {
                                        reason: AgentAttentionReason::TurnFinished,
                                        sound_enabled: view.notifications_enabled,
                                    });
                                }
                            }
                        }
                        view.sync_input_placeholder(cx);
                        cx.notify();
                    });
                }));
                return;
            }

            let fallback_diffs = self.model.turn_tool_diffs(turn_id);
            let working_dir = self.turn_diff.working_dir.clone();
            if let Some(summary) =
                EditedFilesSummary::from_tool_diffs(&fallback_diffs, working_dir.as_deref())
            {
                let ops = self.model.upsert_edited_files_for_turn(turn_id, summary);
                if !ops.is_empty() {
                    self.apply_ops(ops);
                    self.emit_live_review_update(turn_id, cx);
                }
            }
        }

        if drain_queue {
            let dispatched = self.dispatch_next_queued_if_ready(cx);
            if !dispatched {
                if !self.queue.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
                if notify_on_idle && !self.model.is_streaming {
                    cx.emit(AgentAttentionRequested {
                        reason: AgentAttentionReason::TurnFinished,
                        sound_enabled: self.notifications_enabled,
                    });
                }
            }
        }
    }

    pub(super) fn emit_live_review_update(&self, turn_id: i32, cx: &mut Context<Self>) {
        let turn_key = Some((cx.entity_id(), turn_id));
        let turn_label = self.model.preceding_user_turn_text(turn_id);
        if let Some(summary) = self
            .model
            .items
            .iter()
            .find(|b| b.turn_id == turn_id && b.kind() == BlockKind::EditedFiles)
            .and_then(|b| b.as_edited_files())
        {
            if summary.raw_diff.as_deref().is_some_and(|s| !s.is_empty())
                || !summary.fallback_diffs.is_empty()
            {
                cx.emit(ReviewDiffsRequested {
                    diffs: summary.fallback_diffs.clone(),
                    raw_patch: summary.raw_diff.clone(),
                    focus_path: None,
                    turn_label,
                    turn_key,
                    is_live_update: true,
                });
            }
        } else {
            cx.emit(ReviewDiffsRequested {
                diffs: Vec::new(),
                raw_patch: None,
                focus_path: None,
                turn_label,
                turn_key,
                is_live_update: true,
            });
        }
    }

    pub(crate) fn review_edited_file_at(
        &mut self,
        item_id: u64,
        file_ix: usize,
        cx: &mut Context<Self>,
    ) {
        let focus_path = self
            .model
            .items
            .iter()
            .find(|b| b.id == item_id && b.kind() == BlockKind::EditedFiles)
            .and_then(|b| b.as_edited_files())
            .and_then(|s| s.files.get(file_ix))
            .map(|f| f.path.clone());
        self.review_edited_files(item_id, focus_path, cx);
    }

    pub fn review_edited_files(
        &mut self,
        item_id: u64,
        focus_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((turn_id, summary)) = self
            .model
            .items
            .iter()
            .find(|b| b.id == item_id && b.kind() == BlockKind::EditedFiles)
            .and_then(|b| b.as_edited_files().map(|s| (b.turn_id, s)))
        else {
            return;
        };
        let turn_key = Some((cx.entity_id(), turn_id));
        let turn_label = self.model.preceding_user_turn_text(turn_id);
        if summary.raw_diff.as_deref().is_some_and(|s| !s.is_empty())
            || !summary.fallback_diffs.is_empty()
        {
            cx.emit(ReviewDiffsRequested {
                diffs: summary.fallback_diffs.clone(),
                raw_patch: summary.raw_diff.clone(),
                focus_path,
                turn_label,
                turn_key,
                is_live_update: false,
            });
            return;
        }
        let backend_opt = self.turn_diff.backend.clone();
        let dir_opt = backend_opt.as_ref().and_then(|b| {
            self.turn_diff
                .working_dir
                .clone()
                .filter(|d| !b.requires_local_working_dir() || d.exists())
        });
        if let (Some(backend), Some(dir)) = (backend_opt, dir_opt) {
            let summary_bg = summary.clone();
            let fallback_blob = summary.fallback_diffs_blob.clone();
            let loader_opt = self.tool_blobs.loader.clone();
            cx.spawn(async move |this, cx| {
                let (raw_patch, loaded_diffs) = cx
                    .background_executor()
                    .spawn(async move {
                        if let Some(patch) = backend
                            .load_patch(&dir, &summary_bg)
                            .filter(|s| !s.trim().is_empty())
                        {
                            return (Some(patch), Vec::new());
                        }
                        if let (Some(hash), Some(loader)) = (fallback_blob, loader_opt) {
                            let diffs = load_offloaded_fallback_diffs(&hash, &loader);
                            if !diffs.is_empty() {
                                return (None, diffs);
                            }
                        }
                        (None, Vec::new())
                    })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if raw_patch.is_some() || !loaded_diffs.is_empty() {
                        cx.emit(ReviewDiffsRequested {
                            diffs: loaded_diffs,
                            raw_patch,
                            focus_path,
                            turn_label,
                            turn_key,
                            is_live_update: false,
                        });
                        return;
                    }
                    view.show_toast("No diff available to review", cx);
                });
            })
            .detach();
        } else if let Some(hash) = summary.fallback_diffs_blob.clone()
            && let Some(loader) = self.tool_blobs.loader.clone()
        {
            cx.spawn(async move |this, cx| {
                let loaded_diffs = cx
                    .background_executor()
                    .spawn(async move {
                        let diffs = load_offloaded_fallback_diffs(&hash, &loader);
                        (!diffs.is_empty()).then_some(diffs)
                    })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if let Some(diffs) = loaded_diffs {
                        cx.emit(ReviewDiffsRequested {
                            diffs,
                            raw_patch: None,
                            focus_path,
                            turn_label,
                            turn_key,
                            is_live_update: false,
                        });
                        return;
                    }
                    view.show_toast("No diff available to review", cx);
                });
            })
            .detach();
        } else {
            self.show_toast("No diff available to review", cx);
        }
    }

    pub fn toggle_revert_edited_files(&mut self, item_id: u64, cx: &mut Context<Self>) {
        if self.turn_diff.reverting_item_ids.contains(&item_id) {
            return;
        }
        let Some(backend) = self.turn_diff.backend.clone() else {
            return;
        };
        let Some(mut summary) = self
            .model
            .items
            .iter()
            .find(|b| b.id == item_id && b.kind() == BlockKind::EditedFiles)
            .and_then(|b| b.as_edited_files().cloned())
        else {
            return;
        };
        let working_dir = self.turn_diff.working_dir.clone();
        let was_reverted = summary.is_reverted;
        let had_offloaded_diffs =
            summary.fallback_diffs.is_empty() && summary.fallback_diffs_blob.is_some();
        let loader_opt = had_offloaded_diffs
            .then(|| self.tool_blobs.loader.clone())
            .flatten();
        self.turn_diff.reverting_item_ids.insert(item_id);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (ok, updated_summary) = cx
                .background_executor()
                .spawn(async move {
                    if had_offloaded_diffs
                        && let Some(ref hash) = summary.fallback_diffs_blob
                        && let Some(loader) = loader_opt
                    {
                        summary.fallback_diffs = load_offloaded_fallback_diffs(hash, &loader);
                    }
                    let ok = if was_reverted {
                        backend.restore_turn(working_dir.as_deref(), &mut summary)
                    } else {
                        backend.revert_turn(working_dir.as_deref(), &mut summary)
                    };
                    if had_offloaded_diffs {
                        summary.evict_fallback_diffs();
                    }
                    (ok, summary)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.turn_diff.reverting_item_ids.remove(&item_id);
                if ok {
                    let ops = view
                        .model
                        .set_edited_files_for_item(item_id, updated_summary);
                    view.apply_ops(ops);
                    cx.emit(WorkingTreeChanged);
                } else {
                    let msg = if was_reverted {
                        "Failed to restore turn changes"
                    } else {
                        "Failed to revert turn changes"
                    };
                    view.show_toast(msg, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_checkpoint_menu(
        &mut self,
        turn_id: i32,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.turn_diff.backend.is_none() || self.model.checkpoint_for_turn(turn_id).is_none() {
            return;
        }
        self.open_avatar_context_menu(Some(turn_id), AuthorRole::User, anchor, cx);
    }

    pub(crate) fn open_avatar_context_menu(
        &mut self,
        turn_id: Option<i32>,
        role: AuthorRole,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.overlays.config_menu = None;
        self.overlays.selection_menu = None;
        self.overlays.link_menu = None;
        self.avatars.popover = None;
        self.clear_hover_state();
        self.overlays.checkpoint_menu = Some(CheckpointMenuState {
            turn_id,
            role,
            anchor,
            selected_idx: 0,
            previous_focus: None,
        });
        self.scroll.pending_focus_handle = Some(self.overlays.checkpoint_menu_focus.clone());
        cx.notify();
    }

    pub(crate) fn open_checkpoint_menu_action(
        &mut self,
        _: &OpenCheckpointMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlays.image_viewer.is_some() {
            return;
        }
        if self.overlays.checkpoint_menu.is_some() {
            self.close_checkpoint_menu_with_focus(window, cx);
            return;
        }
        let vp = self.list_state.viewport_bounds();
        let fallback_anchor = if vp.size.width > px(1.) && vp.size.height > px(1.) {
            Point::new(vp.left() + px(28.), vp.top() + px(24.))
        } else {
            Point::new(px(28.), px(24.))
        };
        let target = if let Some(sel) = self.selection_state.selection
            && let Some((ix, item)) = self
                .model
                .items
                .iter()
                .enumerate()
                .find(|(_, b)| b.id == sel.focus.item_id)
        {
            let anchor = self.row_bounds(ix).map_or(fallback_anchor, |rb| {
                Point::new(rb.left() + px(24.), rb.top() + px(20.))
            });
            Some((Some(item.turn_id), item.author, anchor))
        } else if let Some(user_tid) = self.model.last_user_turn_id() {
            let anchor = self
                .model
                .items
                .iter()
                .position(|b| b.turn_id == user_tid)
                .and_then(|ix| self.row_bounds(ix))
                .map_or(fallback_anchor, |rb| {
                    Point::new(rb.left() + px(24.), rb.top() + px(20.))
                });
            Some((Some(user_tid), AuthorRole::User, anchor))
        } else {
            self.model
                .items
                .last()
                .map(|item| (Some(item.turn_id), item.author, fallback_anchor))
        };
        let Some((turn_id, role, anchor)) = target else {
            return;
        };
        let replaced_prev_focus = self
            .overlays
            .config_menu
            .take()
            .and_then(|m| m.previous_focus)
            .or_else(|| self.avatars.popover.take().and_then(|p| p.previous_focus));
        self.clear_config_filter(cx);
        let prev_focus = replaced_prev_focus.or_else(|| window.focused(cx));
        self.overlays.selection_menu = None;
        self.clear_hover_state();
        self.overlays.checkpoint_menu = Some(CheckpointMenuState {
            turn_id,
            role,
            anchor,
            selected_idx: 0,
            previous_focus: prev_focus,
        });
        let focus = self.overlays.checkpoint_menu_focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn close_checkpoint_menu_with_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = self.overlays.checkpoint_menu.take() {
            let target = menu
                .previous_focus
                .unwrap_or_else(|| self.focus_handle.clone());
            window.focus(&target, cx);
            cx.notify();
        }
    }

    fn checkpoint_menu_actions(&self, menu: &CheckpointMenuState) -> Vec<CheckpointMenuAction> {
        let is_restoring = !self.turn_diff.restoring_checkpoint_turns.is_empty();
        let checkpoint_turn_id = menu.turn_id.filter(|&tid| {
            menu.role == AuthorRole::User
                && self.turn_diff.backend.is_some()
                && self.model.checkpoint_for_turn(tid).is_some()
        });
        let can_undo_restore = checkpoint_turn_id.is_some_and(|tid| {
            self.model
                .checkpoint_for_turn(tid)
                .is_some_and(|cp| cp.undo_restore_snapshot.is_some())
        });
        let msg_text = menu
            .turn_id
            .map_or_default(|tid| self.model.turn_copy_text(tid, menu.role));
        let avatar_tab = match menu.role {
            AuthorRole::User => crate::avatar_settings::AvatarPopoverTab::UserAvatar,
            AuthorRole::Agent => crate::avatar_settings::AvatarPopoverTab::AgentAvatar,
        };
        let mut actions = Vec::with_capacity(4);
        if let Some(cp_turn_id) = checkpoint_turn_id
            && !is_restoring
        {
            if can_undo_restore {
                actions.push(CheckpointMenuAction::UndoRestore(cp_turn_id));
            }
            actions.push(CheckpointMenuAction::Restore(cp_turn_id));
        }
        if !msg_text.is_empty() {
            actions.push(CheckpointMenuAction::CopyMessage(msg_text));
        }
        actions.push(CheckpointMenuAction::AvatarSettings(avatar_tab));
        actions
    }

    pub(crate) fn step_checkpoint_menu_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(menu) = self.overlays.checkpoint_menu.as_ref() else {
            return;
        };
        let count = self.checkpoint_menu_actions(menu).len();
        if count == 0 {
            return;
        }
        if let Some(menu) = self.overlays.checkpoint_menu.as_mut() {
            let cur = menu.selected_idx.min(count - 1);
            let next = if delta >= 0 {
                (cur + delta.unsigned_abs()) % count
            } else {
                (cur + count - (delta.unsigned_abs() % count)) % count
            };
            menu.selected_idx = next;
            cx.notify();
        }
    }

    pub(crate) fn confirm_checkpoint_menu_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.overlays.checkpoint_menu.as_ref() else {
            return;
        };
        let anchor = menu.anchor;
        let selected_idx = menu.selected_idx;
        let actions = self.checkpoint_menu_actions(menu);
        let Some(action) = actions
            .get(selected_idx.min(actions.len().saturating_sub(1)))
            .cloned()
        else {
            return;
        };
        match action {
            CheckpointMenuAction::UndoRestore(cp_turn_id) => {
                self.close_checkpoint_menu_with_focus(window, cx);
                self.undo_restore_checkpoint_for_turn(cp_turn_id, cx);
            }
            CheckpointMenuAction::Restore(cp_turn_id) => {
                self.close_checkpoint_menu_with_focus(window, cx);
                self.restore_checkpoint_for_turn(cp_turn_id, cx);
            }
            CheckpointMenuAction::CopyMessage(msg_text) => {
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(msg_text),
                );
                self.close_checkpoint_menu_with_focus(window, cx);
            }
            CheckpointMenuAction::AvatarSettings(avatar_tab) => {
                self.close_checkpoint_menu_with_focus(window, cx);
                let popover_anchor = gpui::Point::new(anchor.x - px(24.), anchor.y + px(18.));
                self.open_avatar_popover_in_window(avatar_tab, popover_anchor, window, cx);
            }
        }
    }

    pub fn restore_checkpoint_for_turn(&mut self, turn_id: i32, cx: &mut Context<Self>) {
        if !self.turn_diff.restoring_checkpoint_turns.is_empty() {
            return;
        }
        if self.model.is_streaming {
            self.show_toast("Stop streaming before restoring checkpoint", cx);
            return;
        }
        let Some(backend) = self.turn_diff.backend.clone() else {
            return;
        };
        let Some(dir) = self
            .turn_diff
            .working_dir
            .clone()
            .filter(|d| !backend.requires_local_working_dir() || d.exists())
        else {
            self.show_toast("Working directory unavailable", cx);
            return;
        };
        let Some(mut checkpoint) = self.model.checkpoint_for_turn(turn_id).cloned() else {
            return;
        };
        self.turn_diff.restoring_checkpoint_turns.insert(turn_id);
        cx.notify();

        let target_snapshot = checkpoint.snapshot.clone();
        let existing_undo = checkpoint.undo_restore_snapshot.clone();
        cx.spawn(async move |this, cx| {
            let (ok, pre_restore) = cx
                .background_executor()
                .spawn(async move {
                    let pre_restore = if existing_undo.is_none() {
                        backend
                            .capture_snapshot(&dir)
                            .and_then(|s| backend.snapshot_to_checkpoint(&s))
                    } else {
                        existing_undo
                    };
                    let ok = backend.restore_checkpoint(&dir, &target_snapshot);
                    (ok, pre_restore)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.turn_diff.restoring_checkpoint_turns.remove(&turn_id);
                if ok {
                    checkpoint.undo_restore_snapshot = pre_restore;
                    let mut ops = view.model.set_checkpoint_for_turn(turn_id, checkpoint);
                    ops.extend(view.model.set_checkpoint_reverted_after_turn(turn_id, true));
                    view.apply_ops(ops);
                    cx.emit(WorkingTreeChanged);
                    view.show_toast("Checkpoint restored", cx);
                } else {
                    view.show_toast("Failed to restore checkpoint", cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn undo_restore_checkpoint_for_turn(&mut self, turn_id: i32, cx: &mut Context<Self>) {
        if !self.turn_diff.restoring_checkpoint_turns.is_empty() {
            return;
        }
        if self.model.is_streaming {
            self.show_toast("Stop streaming before undoing restore", cx);
            return;
        }
        let Some(backend) = self.turn_diff.backend.clone() else {
            return;
        };
        let Some(dir) = self
            .turn_diff
            .working_dir
            .clone()
            .filter(|d| !backend.requires_local_working_dir() || d.exists())
        else {
            self.show_toast("Working directory unavailable", cx);
            return;
        };
        let Some(mut checkpoint) = self.model.checkpoint_for_turn(turn_id).cloned() else {
            return;
        };
        let Some(undo_snapshot) = checkpoint.undo_restore_snapshot.clone() else {
            return;
        };
        self.turn_diff.restoring_checkpoint_turns.insert(turn_id);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let ok = cx
                .background_executor()
                .spawn(async move { backend.restore_checkpoint(&dir, &undo_snapshot) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.turn_diff.restoring_checkpoint_turns.remove(&turn_id);
                if ok {
                    checkpoint.undo_restore_snapshot = None;
                    let mut ops = view.model.set_checkpoint_for_turn(turn_id, checkpoint);
                    ops.extend(
                        view.model
                            .set_checkpoint_reverted_after_turn(turn_id, false),
                    );
                    view.apply_ops(ops);
                    cx.emit(WorkingTreeChanged);
                    view.show_toast("Checkpoint restore undone", cx);
                } else {
                    view.show_toast("Failed to undo checkpoint restore", cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_checkpoint_popover(
        &self,
        menu: &CheckpointMenuState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let turn_id = menu.turn_id;
        let role = menu.role;
        let anchor = menu.anchor;
        let hover_bg = t.hover;
        let is_restoring = !self.turn_diff.restoring_checkpoint_turns.is_empty();
        let checkpoint_turn_id = turn_id.filter(|&tid| {
            role == AuthorRole::User
                && self.turn_diff.backend.is_some()
                && self.model.checkpoint_for_turn(tid).is_some()
        });
        let can_undo_restore = checkpoint_turn_id.is_some_and(|tid| {
            self.model
                .checkpoint_for_turn(tid)
                .is_some_and(|cp| cp.undo_restore_snapshot.is_some())
        });
        let msg_text = turn_id.map_or_default(|tid| self.model.turn_copy_text(tid, role));
        let timestamp_parts = turn_id
            .and_then(|tid| self.model.turn_timestamp(tid))
            .map(|ts| {
                crate::model::format_message_timestamp_parts(ts, crate::model::unix_now_secs())
            });
        let avatar_tab = match role {
            AuthorRole::User => crate::avatar_settings::AvatarPopoverTab::UserAvatar,
            AuthorRole::Agent => crate::avatar_settings::AvatarPopoverTab::AgentAvatar,
        };

        let mut rows = div().flex().flex_col().gap(px(2.));
        let mut has_previous_section = false;
        let action_count = self.checkpoint_menu_actions(menu).len();
        let highlighted_ix = (action_count > 0).then(|| menu.selected_idx.min(action_count - 1));
        let mut cur_action_ix = 0usize;

        if let Some(cp_turn_id) = checkpoint_turn_id {
            if can_undo_restore {
                let is_highlighted = !is_restoring && highlighted_ix == Some(cur_action_ix);
                if !is_restoring {
                    cur_action_ix += 1;
                }
                rows = rows.child(
                    div()
                        .id("checkpoint-menu-undo-restore")
                        .w_full()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .when(is_highlighted, |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(aera_ui::rem_px(12.5))
                        .text_color(if is_restoring { t.muted } else { t.info })
                        .when(!is_restoring, |d| {
                            d.hover(move |s| s.bg(hover_bg))
                                .cursor(CursorStyle::PointingHand)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_checkpoint_menu_with_focus(window, cx);
                                    this.undo_restore_checkpoint_for_turn(cp_turn_id, cx);
                                }))
                        })
                        .child(if is_restoring {
                            "Undoing Restore..."
                        } else {
                            "Undo Restore"
                        }),
                );
            }
            let is_highlighted = !is_restoring && highlighted_ix == Some(cur_action_ix);
            if !is_restoring {
                cur_action_ix += 1;
            }
            rows = rows.child(
                div()
                    .id("checkpoint-menu-restore")
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .when(is_highlighted, |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(aera_ui::rem_px(12.5))
                    .text_color(if is_restoring { t.muted } else { t.fg })
                    .when(!is_restoring, |d| {
                        d.hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_checkpoint_menu_with_focus(window, cx);
                                this.restore_checkpoint_for_turn(cp_turn_id, cx);
                            }))
                    })
                    .child(if is_restoring {
                        "Restoring Checkpoint..."
                    } else {
                        "Restore Checkpoint"
                    }),
            );
            has_previous_section = true;
        }

        if has_previous_section {
            rows = rows.child(div().h(px(1.)).mx(px(6.)).my(px(2.)).bg(t.border));
        }

        if !msg_text.is_empty() {
            let is_highlighted = highlighted_ix == Some(cur_action_ix);
            cur_action_ix += 1;
            rows = rows.child(
                div()
                    .id("checkpoint-menu-copy")
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .when(is_highlighted, |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .text_size(aera_ui::rem_px(12.5))
                    .text_color(t.fg)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(msg_text.clone()),
                        );
                        this.close_checkpoint_menu_with_focus(window, cx);
                    }))
                    .child("Copy Message"),
            );
        }

        let is_avatar_highlighted = highlighted_ix == Some(cur_action_ix);
        rows = rows.child(
            div()
                .id("checkpoint-menu-avatar-settings")
                .debug_selector(|| "checkpoint-menu-avatar-settings".to_string())
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .when(is_avatar_highlighted, |d| d.bg(hover_bg))
                .flex()
                .items_center()
                .text_size(aera_ui::rem_px(12.5))
                .text_color(t.fg)
                .hover(move |s| s.bg(hover_bg))
                .cursor(CursorStyle::PointingHand)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_checkpoint_menu_with_focus(window, cx);
                    let popover_anchor = gpui::Point::new(anchor.x - px(24.), anchor.y + px(18.));
                    this.open_avatar_popover_in_window(avatar_tab, popover_anchor, window, cx);
                }))
                .child("Avatar Settings"),
        );

        if let Some((abs_time, rel_time)) = timestamp_parts {
            let has_abs = !abs_time.is_empty();
            rows = rows
                .child(div().h(px(1.)).mx(px(6.)).my(px(2.)).bg(t.border))
                .child(
                    div()
                        .id("checkpoint-menu-timestamp")
                        .debug_selector(|| "checkpoint-menu-timestamp".to_string())
                        .w_full()
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(aera_ui::rem_px(11.5))
                        .when(has_abs, |d| {
                            d.child(div().text_color(t.muted).child(abs_time))
                                .child(div().text_color(t.dim).child("·"))
                        })
                        .child(div().text_color(t.dim).child(rel_time)),
                );
        }

        div()
            .id("checkpoint-menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_checkpoint_menu_with_focus(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_checkpoint_menu_with_focus(window, cx);
                }),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("checkpoint-menu-popover")
                            .debug_selector(|| "checkpoint-menu-popover".to_string())
                            .track_focus(&self.overlays.checkpoint_menu_focus)
                            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                                this.step_checkpoint_menu_selection(-1, cx);
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                                this.step_checkpoint_menu_selection(1, cx);
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &QuoteSelection, window, cx| {
                                this.confirm_checkpoint_menu_selection(window, cx);
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                                this.close_checkpoint_menu_with_focus(window, cx);
                                cx.stop_propagation();
                            }))
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                let ks = &ev.keystroke;
                                if ks.modifiers.platform
                                    || ks.modifiers.control
                                    || ks.modifiers.alt
                                    || ks.modifiers.shift
                                {
                                    return;
                                }
                                if ks.key == "space" {
                                    this.confirm_checkpoint_menu_selection(window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .w(px(228.))
                            .p(px(5.))
                            .rounded(px(10.))
                            .bg(t.surface_elevated)
                            .border_1()
                            .border_color(t.border_strong)
                            .shadow_md()
                            .occlude()
                            .on_mouse_down_out(cx.listener(
                                |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    let vp = this.list_state.viewport_bounds();
                                    if f32::from(vp.size.width) > 1.0
                                        && f32::from(vp.size.height) > 1.0
                                        && vp.contains(&ev.position)
                                    {
                                        return;
                                    }
                                    if this.overlays.checkpoint_menu.take().is_some() {
                                        if this.scroll.pending_focus_handle.as_ref()
                                            == Some(&this.overlays.checkpoint_menu_focus)
                                        {
                                            this.scroll.pending_focus_handle = None;
                                        }
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(rows),
                    ),
            ))
            .into_any_element()
    }
}

#[derive(Clone, Debug)]
enum CheckpointMenuAction {
    UndoRestore(i32),
    Restore(i32),
    CopyMessage(String),
    AvatarSettings(crate::avatar_settings::AvatarPopoverTab),
}
