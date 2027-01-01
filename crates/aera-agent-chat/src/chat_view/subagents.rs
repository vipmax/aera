use super::*;
use crate::model::{
    PersistedChatSession, PersistedSubagentSession, PreparedToolBlob, SavedTurnTimestamp,
    SavedUserTurnImages, SubagentCardBlock, SubagentRecord, SubagentSummary, SubagentTree,
    SubagentWorkState, ToolDiff, extract_referenced_sessions,
};

/// Navigation request emitted by [`ChatView`] when the user clicks a subagent card,
/// breadcrumb, running-subagents pill, or the `←` back button inside a subagent view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentNavigateRequested {
    /// Subagent session ID of the view that emitted this navigation (`None` = root view).
    pub source_subagent_id: Option<String>,
    /// `None` returns to the root parent session; `Some(id)` opens that child session.
    pub target_subagent_id: Option<String>,
    /// When `true` (`Shift+Click` or Split button), open in an adjacent `AgentPanel`.
    pub open_in_new_panel: bool,
}

impl EventEmitter<SubagentNavigateRequested> for ChatView {}

/// Read-only role metadata attached to a child [`ChatView`] representing an ACP subagent.
#[derive(Clone, Debug)]
pub struct SubagentRoleState {
    pub session_id: String,
    pub parent_session_id: String,
    pub root_session_id: String,
    pub title: String,
    pub description: Option<String>,
    pub model_label: Option<String>,
    pub parent_title: String,
    pub breadcrumbs: Vec<(Option<String>, String)>,
    pub state: SubagentWorkState,
    pub can_cancel: bool,
    pub effective_cwd: Option<PathBuf>,
    pub differs_from_parent_cwd: bool,
    /// Weak reference to the top-level chat, shared by every nested subagent view.
    pub root_chat: WeakEntity<ChatView>,
}

pub(crate) struct ReplayedSubagentSnapshot {
    expanded_groups: Vec<i32>,
    expanded_tools: Vec<String>,
    tool_group_elapsed: Vec<(i32, u32)>,
    turn_timestamps: Vec<SavedTurnTimestamp>,
    tool_diffs: Vec<(Vec<ToolDiff>, Option<String>)>,
    user_images: Vec<SavedUserTurnImages>,
    selection: acp::ReplaySelectionSnapshot,
}

/// Host-side registry of announced subagents owned by a root [`ChatView`].
#[derive(Default)]
pub(crate) struct SubagentHostState {
    pub(crate) tree: SubagentTree,
    pub(crate) views: HashMap<String, Entity<ChatView>>,
    pub(crate) subscriptions: HashMap<String, Vec<Subscription>>,
    /// Real wire ACP root session ID when distinct from `model.session_id` (e.g. remote `rsess-*`).
    pub(crate) root_wire_session_id: Option<String>,
    pub(crate) revision: u64,
}

impl ChatView {
    #[must_use]
    pub const fn is_subagent(&self) -> bool {
        self.subagent_role.is_some()
    }

    #[must_use]
    pub const fn subagent_role(&self) -> Option<&SubagentRoleState> {
        self.subagent_role.as_ref()
    }

    #[must_use]
    pub const fn subagents_revision(&self) -> u64 {
        self.subagents.revision
    }

    pub(crate) fn emit_subagent_navigate(
        &self,
        target_subagent_id: Option<String>,
        open_in_new_panel: bool,
        cx: &mut Context<Self>,
    ) {
        cx.emit(SubagentNavigateRequested {
            source_subagent_id: self.subagent_role.as_ref().map(|r| r.session_id.clone()),
            target_subagent_id,
            open_in_new_panel,
        });
    }

    #[must_use]
    pub fn has_subagents(&self) -> bool {
        !self.subagents.tree.is_empty()
    }

    #[must_use]
    pub fn has_any_running_subagent(&self) -> bool {
        self.subagents.tree.has_any_running()
    }

    #[must_use]
    pub fn has_any_subagent_needs_approval(&self) -> bool {
        self.subagents.tree.has_any_needs_approval()
    }

    #[must_use]
    pub fn subagent_chat(&self, session_id: &str) -> Option<Entity<ChatView>> {
        self.subagents.views.get(session_id).cloned()
    }

    #[must_use]
    pub(crate) fn effective_root_session_id(&self) -> &str {
        self.subagents
            .root_wire_session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.model.session_id.0.as_ref())
    }

    #[must_use]
    pub fn subagent_summaries(&self) -> Vec<SubagentSummary> {
        self.subagents.tree.preorder_summaries(
            self.effective_root_session_id(),
            self.turn_diff.working_dir.as_deref(),
        )
    }

    /// Returns `(child_session_id, child_order, child_title, child_chat)` for the first subagent
    /// currently awaiting a permission decision, so the parent composer can mirror it.
    pub(crate) fn first_pending_subagent_permission(
        &self,
        cx: &App,
    ) -> Option<(String, usize, String, Entity<ChatView>)> {
        for rec in self.subagents.tree.iter() {
            if let Some(child) = self.subagents.views.get(&rec.session_id)
                && child.read(cx).queue.pending_permission.is_some()
            {
                return Some((
                    rec.session_id.clone(),
                    rec.order,
                    rec.display_title(),
                    child.clone(),
                ));
            }
        }
        None
    }

    /// Returns `(child_session_id, child_title, message, child_chat)` for the first subagent
    /// currently awaiting an elicitation response.
    pub(crate) fn first_pending_subagent_elicitation(
        &self,
        cx: &App,
    ) -> Option<(String, String, String, Entity<ChatView>)> {
        for rec in self.subagents.tree.iter() {
            if let Some(child) = self.subagents.views.get(&rec.session_id)
                && let Some(elicit) = child.read(cx).queue.pending_elicitation.as_ref()
            {
                return Some((
                    rec.session_id.clone(),
                    rec.display_title(),
                    elicit.message_text().to_string(),
                    child.clone(),
                ));
            }
        }
        None
    }

    /// Creates a child [`ChatView`] configured in read-only ACP subagent mode.
    fn new_subagent_child(
        &self,
        role: SubagentRoleState,
        cx: &mut Context<Self>,
    ) -> Entity<ChatView> {
        let theme = self.theme.clone();
        let layout_widths = self.layout_widths;
        let smooth_scroll = self.smooth_scroll_enabled;
        let notifications = self.notifications_enabled;
        let external_image_viewer = self.overlays.external_image_viewer;
        let is_remote_session = self.is_remote_session;
        let file_icon_renderer = self.turn_diff.file_icon_renderer.clone();
        let file_icon_painter = self.turn_diff.file_icon_painter.clone();
        let tool_blob_loader = self.tool_blobs.loader.clone();
        let avatar_agent_id = self.avatars.agent_id.clone();
        let avatar_agent_label = self.avatars.agent_label.clone();
        let avatar_size = self.avatars.size;
        let avatar_agent = self.avatars.agent_avatar.clone();
        let avatar_user = self.avatars.user_avatar.clone();
        let avatar_agent_bytes = self.avatars.agent_avatar_bytes.clone();
        let avatar_user_bytes = self.avatars.user_avatar_bytes.clone();
        let saved_agent_paths = Arc::clone(&self.avatars.saved_agent_paths);
        let available_profiles = self.avatars.available_profiles.clone();
        let child_sid = role.session_id.clone();
        let working_dir = role.effective_cwd.clone();

        cx.new(|cx| {
            let mut model = ChatSessionModel::default();
            model.session_id = SessionId::new(child_sid);
            model.status_text = role.state.short_label().to_string();
            let mut view = Self::init_common(
                ChatViewInit {
                    model,
                    list_alignment: ListAlignment::Top,
                    placeholder: "",
                    show_titlebar: false,
                    working_dir,
                    acp: AcpRuntimeState {
                        is_acp: true,
                        ..AcpRuntimeState::default()
                    },
                },
                cx,
            );
            view.subagent_role = Some(role);
            view.theme = theme.clone();
            view.layout_widths = layout_widths;
            view.smooth_scroll_enabled = smooth_scroll;
            view.notifications_enabled = notifications;
            view.overlays.external_image_viewer = external_image_viewer;
            view.is_remote_session = is_remote_session;
            view.turn_diff.file_icon_renderer = file_icon_renderer;
            view.turn_diff.file_icon_painter = file_icon_painter;
            view.tool_blobs.loader = tool_blob_loader;
            view.avatars.agent_id = avatar_agent_id;
            view.avatars.agent_label = avatar_agent_label;
            view.avatars.size = avatar_size;
            view.avatars.agent_avatar = avatar_agent;
            view.avatars.user_avatar = avatar_user;
            view.avatars.agent_avatar_bytes = avatar_agent_bytes;
            view.avatars.user_avatar_bytes = avatar_user_bytes;
            view.avatars.saved_agent_paths = saved_agent_paths;
            view.avatars.available_profiles = available_profiles;
            view.render_cache.tool_mb_theme = Arc::new(tool_multibuffer_theme(&theme));
            view
        })
    }

    fn root_display_title(&self) -> String {
        for item in self
            .model
            .items
            .iter()
            .filter(|i| i.author == AuthorRole::User)
        {
            let stripped = crate::model::strip_injected_system_instructions_str(item.markdown());
            if let Some(line) = stripped.lines().map(str::trim).find(|l| !l.is_empty()) {
                let mut truncated = String::new();
                for ch in line.chars().take(48) {
                    truncated.push(ch);
                }
                if line.chars().count() > 48 {
                    truncated.push('…');
                }
                return truncated;
            }
        }
        if !self.avatars.agent_label.trim().is_empty() {
            return self.avatars.agent_label.clone();
        }
        "Parent".to_string()
    }

    fn build_role_state(&self, session_id: &str, cx: &Context<Self>) -> Option<SubagentRoleState> {
        let rec = self.subagents.tree.get(session_id)?;
        let root_sid = self.effective_root_session_id();
        let root_title = self.root_display_title();
        let parent_title = if rec.parent_session_id == root_sid || rec.parent_session_id.is_empty()
        {
            root_title.clone()
        } else {
            self.subagents
                .tree
                .get(&rec.parent_session_id)
                .map_or_else(|| root_title.clone(), SubagentRecord::display_title)
        };
        let root_cwd = self.turn_diff.working_dir.as_deref();
        let effective_cwd = self.subagents.tree.effective_cwd(session_id, root_cwd);
        let parent_effective_cwd = if rec.parent_session_id == root_sid {
            root_cwd.map(Path::to_path_buf)
        } else {
            self.subagents
                .tree
                .effective_cwd(&rec.parent_session_id, root_cwd)
        };
        let differs_from_parent_cwd = effective_cwd != parent_effective_cwd;
        let breadcrumbs = self
            .subagents
            .tree
            .breadcrumbs(session_id, root_sid, &root_title);
        let root_chat = self
            .subagent_role
            .as_ref()
            .map_or_else(|| cx.weak_entity(), |role| role.root_chat.clone());

        Some(SubagentRoleState {
            session_id: rec.session_id.clone(),
            parent_session_id: rec.parent_session_id.clone(),
            root_session_id: root_sid.to_string(),
            title: rec.display_title(),
            description: rec.description.clone(),
            model_label: rec.model_label.clone(),
            parent_title,
            breadcrumbs,
            state: rec.state.clone(),
            can_cancel: rec.can_cancel,
            effective_cwd,
            differs_from_parent_cwd,
            root_chat,
        })
    }

    fn ensure_subagent_view(
        &mut self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ChatView>> {
        if let Some(existing) = self.subagents.views.get(session_id) {
            return Some(existing.clone());
        }
        let role = self.build_role_state(session_id, cx)?;
        let child = self.new_subagent_child(role, cx);

        // Forward interactive events from child `ChatView` up through the root `ChatView`
        // so ReviewDiffs, OpenFile, MarkdownPreview, ImageViewer, Attention, and Navigation
        // work identically inside subagent views and split panels.
        let sub_review = cx.subscribe(&child, |_, _, ev: &ReviewDiffsRequested, cx| {
            cx.emit(ev.clone());
        });
        let sub_img = cx.subscribe(&child, |_, _, ev: &OpenImageViewerRequested, cx| {
            cx.emit(ev.clone());
        });
        let sub_md = cx.subscribe(&child, |_, _, ev: &PreviewMarkdownRequested, cx| {
            cx.emit(ev.clone());
        });
        let sub_file = cx.subscribe(&child, |_, _, ev: &OpenFileRequested, cx| {
            cx.emit(ev.clone());
        });
        let sub_file_act = cx.subscribe(&child, |_, _, ev: &FilePathActionRequested, cx| {
            cx.emit(ev.clone());
        });
        let sub_att = cx.subscribe(&child, |_, _, ev: &AgentAttentionRequested, cx| {
            cx.emit(*ev);
        });
        let sub_nav = cx.subscribe(&child, |_, _, ev: &SubagentNavigateRequested, cx| {
            cx.emit(ev.clone());
        });

        self.subagents.subscriptions.insert(
            session_id.to_string(),
            vec![
                sub_review,
                sub_img,
                sub_md,
                sub_file,
                sub_file_act,
                sub_att,
                sub_nav,
            ],
        );
        self.subagents
            .views
            .insert(session_id.to_string(), child.clone());
        Some(child)
    }

    fn build_card_for_subagent(&self, session_id: &str) -> Option<SubagentCardBlock> {
        let rec = self.subagents.tree.get(session_id)?;
        let root_cwd = self.turn_diff.working_dir.as_deref();
        let eff_cwd = self.subagents.tree.effective_cwd(session_id, root_cwd);
        let diff_cwd = match (eff_cwd.as_deref(), root_cwd) {
            (Some(c), Some(r)) if c == r => None,
            (Some(c), _) => Some(c.to_string_lossy().to_string()),
            (None, _) => None,
        };
        Some(SubagentCardBlock {
            session_id: rec.session_id.clone(),
            title: rec.display_title(),
            description: rec.description.clone(),
            model_label: rec.model_label.clone(),
            cwd: diff_cwd,
            state: rec.state.clone(),
            can_cancel: rec.can_cancel,
            has_pending_approval: rec.has_pending_approval,
            tool_count: rec.tool_count,
            latest_activity: rec.latest_activity.clone(),
        })
    }

    fn sync_subagent_card_on_parent_inner(
        &mut self,
        child_session_id: &str,
        apply_root_ops: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(card) = self.build_card_for_subagent(child_session_id) else {
            return false;
        };
        let Some(parent_sid) = self
            .subagents
            .tree
            .get(child_session_id)
            .map(|r| r.parent_session_id.clone())
        else {
            return false;
        };
        let root_sid = self.effective_root_session_id();
        if parent_sid == root_sid
            || parent_sid.is_empty()
            || !self.subagents.tree.contains(&parent_sid)
        {
            let ops = self.model.upsert_subagent_card(card);
            let changed = !ops.is_empty();
            if changed && apply_root_ops {
                self.apply_ops(ops);
            }
            changed
        } else if let Some(parent_view) = self.subagents.views.get(&parent_sid).cloned() {
            parent_view.update(cx, |pv, cx| {
                let ops = pv.model.upsert_subagent_card(card);
                let changed = !ops.is_empty();
                if changed && apply_root_ops {
                    pv.apply_ops(ops);
                    cx.notify();
                }
                changed
            })
        } else {
            false
        }
    }

    fn sync_subagent_card_on_parent(
        &mut self,
        child_session_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sync_subagent_card_on_parent_inner(child_session_id, true, cx)
    }

    pub(super) fn sync_child_role_state(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(role) = self.build_role_state(session_id, cx) else {
            return;
        };
        let is_streaming = role.state.is_running();
        let status_text = role.state.short_label().to_string();
        let working_dir = role.effective_cwd.clone();
        if let Some(child) = self.subagents.views.get(session_id).cloned() {
            child.update(cx, |cv, cx| {
                let was_streaming = cv.model.is_streaming;
                let prev_turn = cv.model.active_streaming_turn_id();
                cv.subagent_role = Some(role);
                cv.turn_diff.working_dir = working_dir;
                if was_streaming && !is_streaming {
                    let ops = cv.model.finish_acp_turn(&status_text);
                    if !ops.is_empty() {
                        cv.apply_ops(ops);
                    }
                    cv.start_aura_fade_if_needed(prev_turn, cx);
                } else {
                    cv.model.is_streaming = is_streaming;
                    cv.model.status_text = status_text;
                }
                cx.notify();
            });
        }
    }

    fn refresh_all_session_message_labels_inner(
        &mut self,
        apply_ops: bool,
        cx: &mut Context<Self>,
    ) {
        let any_has_msgs = self.model.has_session_messages()
            || self
                .subagents
                .views
                .values()
                .any(|v| v.read(cx).model.has_session_messages());
        if !any_has_msgs {
            return;
        }
        let root_sid = self.effective_root_session_id().to_string();
        let root_title = self.root_display_title();
        let labels: HashMap<String, String> = self
            .subagents
            .tree
            .iter()
            .map(|r| (r.session_id.clone(), r.display_title()))
            .collect();
        let resolve = |sid: &str| -> Option<String> {
            if sid == root_sid {
                Some(root_title.clone())
            } else {
                labels.get(sid).cloned()
            }
        };
        if self.model.has_session_messages() {
            let ops = self.model.refresh_session_message_labels(resolve);
            if !ops.is_empty() && apply_ops {
                self.apply_ops(ops);
            }
        }
        let views: Vec<Entity<ChatView>> = self
            .subagents
            .views
            .values()
            .filter(|v| v.read(cx).model.has_session_messages())
            .cloned()
            .collect();
        for view in views {
            view.update(cx, |cv, cx| {
                let ops = cv.model.refresh_session_message_labels(resolve);
                if !ops.is_empty() && apply_ops {
                    cv.apply_ops(ops);
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn refresh_all_session_message_labels(&mut self, cx: &mut Context<Self>) {
        self.refresh_all_session_message_labels_inner(true, cx);
    }

    /// Routes an incoming `SessionNotification` either to the root session, to a `SubagentUpdate`
    /// ownership patch, or to the addressed child subagent [`ChatView`].
    pub(crate) fn route_acp_notification(
        &mut self,
        notif: agent_client_protocol::v1::schema::SessionNotification,
        is_historical: bool,
        cx: &mut Context<Self>,
    ) {
        if let SessionUpdate::SubagentUpdate(ref upd) = notif.update {
            let parent_sid = if notif.session_id.0.is_empty() {
                self.effective_root_session_id().to_string()
            } else {
                notif.session_id.0.to_string()
            };
            let prev_title = self
                .subagents
                .tree
                .get(upd.session_id.0.as_ref())
                .map(SubagentRecord::display_title);
            let Ok(outcome) = self
                .subagents
                .tree
                .apply_update(&parent_sid, upd, is_historical)
            else {
                return;
            };
            let child_sid = outcome.session_id.clone();
            let _ = self.ensure_subagent_view(&child_sid, cx);
            if is_historical {
                // During replay, defer card/role/label sync until `finish_subagents_after_replay`
                // so we avoid O(K*S*N) churn and out-of-sync root `list_state` ops.
                return;
            }
            self.sync_child_role_state(&child_sid, cx);
            // Also refresh descendant breadcrumbs/cwd if this node has children.
            for desc in self.subagents.tree.descendant_ids(&child_sid) {
                self.sync_child_role_state(&desc, cx);
            }

            if outcome.became_cancelled
                && let Some(child_view) = self.subagents.views.get(&child_sid).cloned()
            {
                child_view.update(cx, |cv, cx| {
                    let had_perm = cv.cancel_pending_prompts();
                    let ops = cv.model.mark_unfinished_tools_cancelled();
                    if !ops.is_empty() {
                        cv.apply_ops(ops);
                    }
                    if had_perm {
                        cv.remeasure_permission_rows();
                    }
                    cx.notify();
                });
                if let Some(rec) = self.subagents.tree.get_mut(&child_sid) {
                    rec.has_pending_approval = false;
                }
                self.remeasure_permission_rows();
            }

            let new_title = self
                .subagents
                .tree
                .get(&child_sid)
                .map(SubagentRecord::display_title);
            self.sync_subagent_card_on_parent(&child_sid, cx);
            if outcome.is_new || prev_title != new_title {
                self.refresh_all_session_message_labels(cx);
            }
            self.subagents.revision = self.subagents.revision.wrapping_add(1);
            self.model.metadata_revision = self.model.metadata_revision.wrapping_add(1);
            self.remeasure_composer_row();
            cx.notify();
            return;
        }

        let is_child_target = {
            let notif_sid = notif.session_id.0.as_ref();
            let root_sid = self.effective_root_session_id();
            !notif_sid.is_empty()
                && notif_sid != root_sid
                && self.subagents.tree.contains(notif_sid)
        };

        if is_child_target {
            if let SessionUpdate::Notice(ref notice) = notif.update {
                if !is_historical
                    && let Some(child_view) =
                        self.ensure_subagent_view(notif.session_id.0.as_ref(), cx)
                {
                    child_view.update(cx, |cv, cx| cv.push_session_notice(notice, cx));
                }
                return;
            }
            let notif_sid = notif.session_id.0.to_string();
            let referenced = extract_referenced_sessions(&notif.update);
            let is_config_opt = matches!(notif.update, SessionUpdate::ConfigOptionUpdate(_));
            let is_info_update = matches!(notif.update, SessionUpdate::SessionInfoUpdate(_));
            let is_session_msg = matches!(
                notif.update,
                SessionUpdate::SessionMessage(_) | SessionUpdate::SessionMessageChunk(_)
            );
            let is_tool_or_plan = matches!(
                notif.update,
                SessionUpdate::ToolCall(_)
                    | SessionUpdate::ToolCallUpdate(_)
                    | SessionUpdate::Plan(_)
            );
            let is_text_or_thought = matches!(
                notif.update,
                SessionUpdate::AgentMessageChunk(_) | SessionUpdate::AgentThoughtChunk(_)
            );
            let historical_observed_model = if is_historical
                && let SessionUpdate::ConfigOptionUpdate(ref cfg) = notif.update
            {
                let converted = crate::acp_client::convert_acp_config_options(&cfg.config_options);
                ChatSessionModel::observed_model_label_from_options(&converted)
            } else {
                None
            };
            let check_live_diff = !is_historical && !self.turn_diff.external_watcher_active;
            if let Some(child_view) = self.ensure_subagent_view(&notif_sid, cx) {
                if is_historical {
                    child_view.update(cx, |cv, _| {
                        cv.model.set_replaying(true);
                        let _ = cv.model.apply_acp_notification(notif);
                        cv.model.set_replaying(false);
                        let _ = cv.model.take_pending_snapshot_ops();
                    });
                    if let Some(model) = historical_observed_model
                        && let Some(rec) = self.subagents.tree.get_mut(&notif_sid)
                    {
                        rec.model_label = Some(model);
                    }
                    return;
                }

                let should_update_activity = is_tool_or_plan
                    || (is_text_or_thought
                        && self
                            .subagents
                            .tree
                            .get(&notif_sid)
                            .is_some_and(|r| r.latest_activity.is_none()));

                let (live_diff_trigger, activity_update, info_title, observed_model) = child_view
                    .update(cx, |cv, cx| {
                        let live_diff =
                            check_live_diff && cv.should_trigger_live_diff(&notif.update);
                        let ops = cv.model.apply_acp_notification(notif);
                        let observed_model = if is_config_opt {
                            cv.model.observed_model_label()
                        } else {
                            None
                        };
                        if !ops.is_empty() {
                            cv.apply_ops(ops);
                        }
                        cv.drain_pending_snapshot_ops(cx);
                        cx.notify();
                        let activity =
                            should_update_activity.then(|| cv.model.latest_activity_summary());
                        let info_title =
                            is_info_update.then(|| cv.model.session_info_title.clone());
                        (live_diff, activity, info_title, observed_model)
                    });

                let mut role_changed = false;
                let mut title_changed = false;
                let mut tree_visible_changed = false;
                let mut card_changed = false;

                if let Some(rec) = self.subagents.tree.get_mut(&notif_sid) {
                    if let Some((tool_count, latest_activity)) = activity_update {
                        if rec.tool_count != tool_count {
                            rec.tool_count = tool_count;
                            tree_visible_changed = true;
                            card_changed = true;
                        }
                        if rec.latest_activity != latest_activity {
                            rec.latest_activity = latest_activity;
                            card_changed = true;
                        }
                    }
                    if let Some(new_info_title) = info_title
                        && rec.session_info_title != new_info_title
                    {
                        let prev_display = rec.display_title();
                        rec.session_info_title = new_info_title;
                        role_changed = true;
                        tree_visible_changed = true;
                        card_changed = true;
                        if rec.display_title() != prev_display {
                            title_changed = true;
                        }
                    }
                    if let Some(model) = observed_model
                        && rec.model_label.as_deref() != Some(model.as_str())
                    {
                        rec.model_label = Some(model);
                        role_changed = true;
                        tree_visible_changed = true;
                        card_changed = true;
                    }
                }

                if role_changed {
                    self.sync_child_role_state(&notif_sid, cx);
                    if title_changed {
                        for desc in self.subagents.tree.descendant_ids(&notif_sid) {
                            self.sync_child_role_state(&desc, cx);
                        }
                    }
                }
                let mut parent_card_updated = false;
                if card_changed {
                    parent_card_updated = self.sync_subagent_card_on_parent(&notif_sid, cx);
                }
                for ref_sid in referenced {
                    if self.subagents.tree.contains(&ref_sid)
                        && self.sync_subagent_card_on_parent(&ref_sid, cx)
                    {
                        parent_card_updated = true;
                    }
                }
                if title_changed || is_session_msg {
                    self.refresh_all_session_message_labels(cx);
                }
                if tree_visible_changed {
                    self.subagents.revision = self.subagents.revision.wrapping_add(1);
                    self.model.metadata_revision = self.model.metadata_revision.wrapping_add(1);
                }
                if live_diff_trigger {
                    self.turn_diff.saw_fs_change_in_turn = true;
                    self.schedule_live_turn_diff(cx);
                }
                if tree_visible_changed || parent_card_updated {
                    cx.notify();
                }
            }
            return;
        }

        // Root session notification.
        if let SessionUpdate::Notice(ref notice) = notif.update {
            if !is_historical {
                self.push_session_notice(notice, cx);
            }
            return;
        }
        let referenced = if is_historical {
            Vec::new()
        } else {
            extract_referenced_sessions(&notif.update)
        };
        let is_session_msg = matches!(
            notif.update,
            SessionUpdate::SessionMessage(_) | SessionUpdate::SessionMessageChunk(_)
        );
        let is_user_chunk = matches!(notif.update, SessionUpdate::UserMessageChunk(_));
        if !is_historical
            && self.acp.awaiting_attach_replay
            && super::acp::is_streaming_session_update(&notif.update)
        {
            self.model.is_streaming = true;
            self.model.status_text = "Streaming…".to_string();
        }
        let live_diff_trigger = !is_historical
            && !self.turn_diff.external_watcher_active
            && self.should_trigger_live_diff(&notif.update);
        let had_user_items = is_user_chunk
            && !is_historical
            && self
                .model
                .items
                .iter()
                .any(|i| i.author == AuthorRole::User);
        let ops = self.model.apply_acp_notification(notif);
        if !is_historical {
            self.apply_ops(ops);
            if !self.model.has_loading_placeholder() {
                self.acp.cancel_cleanup_task = None;
            }
            self.drain_pending_snapshot_ops(cx);
            if live_diff_trigger {
                self.schedule_live_turn_diff(cx);
            }
        }
        for ref_sid in referenced {
            if self.subagents.tree.contains(&ref_sid) {
                self.sync_subagent_card_on_parent(&ref_sid, cx);
            }
        }
        if !is_historical && (is_session_msg || (is_user_chunk && !had_user_items)) {
            if self.model.has_session_messages() {
                let root_sid_now = self.effective_root_session_id().to_string();
                let root_title = self.root_display_title();
                let labels: HashMap<String, String> = self
                    .subagents
                    .tree
                    .iter()
                    .map(|r| (r.session_id.clone(), r.display_title()))
                    .collect();
                let ops = self.model.refresh_session_message_labels(|sid| {
                    if sid == root_sid_now {
                        Some(root_title.clone())
                    } else {
                        labels.get(sid).cloned()
                    }
                });
                if !ops.is_empty() {
                    self.apply_ops(ops);
                }
            }
            if is_user_chunk && !had_user_items && !self.subagents.views.is_empty() {
                self.refresh_all_session_message_labels(cx);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn route_permission_prompt(
        &mut self,
        session_id: Option<&SessionId>,
        title: String,
        tool_kind: Option<String>,
        detail: Option<String>,
        options: Vec<PermissionOptionChoice>,
        reply: async_channel::Sender<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let root_sid = self.effective_root_session_id();
        if let Some(sid) = session_id
            && sid.0.as_ref() != root_sid
            && self.subagents.tree.contains(sid.0.as_ref())
        {
            let cid = sid.0.to_string();
            if let Some(child_view) = self.ensure_subagent_view(&cid, cx) {
                child_view.update(cx, |cv, cx| {
                    if let Some(prev) = cv.queue.pending_permission.take() {
                        let _ = prev.reply.try_send(None);
                    }
                    let at_bottom = cv.is_at_bottom();
                    cv.queue.permission_selected_idx = None;
                    cv.queue.pending_permission = Some(PendingPermission {
                        title,
                        tool_kind,
                        detail,
                        options,
                        reply,
                    });
                    if at_bottom {
                        cv.scroll.follow_tail_on_overflow = true;
                    }
                    cv.remeasure_permission_rows();
                    cx.notify();
                });
                if let Some(rec) = self.subagents.tree.get_mut(&cid) {
                    rec.has_pending_approval = true;
                }
                self.sync_subagent_card_on_parent(&cid, cx);
                self.subagents.revision = self.subagents.revision.wrapping_add(1);
                let at_bottom = self.is_at_bottom();
                if at_bottom {
                    self.scroll.follow_tail_on_overflow = true;
                }
                self.remeasure_permission_rows();
                cx.emit(AgentAttentionRequested {
                    reason: AgentAttentionReason::PermissionRequested,
                    sound_enabled: self.notifications_enabled,
                });
                cx.notify();
                return;
            }
        }

        if let Some(prev) = self.queue.pending_permission.take() {
            let _ = prev.reply.try_send(None);
        }
        let at_bottom = self.is_at_bottom();
        self.queue.permission_selected_idx = None;
        self.queue.pending_permission = Some(PendingPermission {
            title,
            tool_kind,
            detail,
            options,
            reply,
        });
        if at_bottom {
            self.scroll.follow_tail_on_overflow = true;
        }
        self.sync_input_placeholder(cx);
        self.remeasure_permission_rows();
        cx.emit(AgentAttentionRequested {
            reason: AgentAttentionReason::PermissionRequested,
            sound_enabled: self.notifications_enabled,
        });
    }

    pub(crate) fn route_elicitation_prompt(
        &mut self,
        session_id: Option<&SessionId>,
        request: crate::elicitation::ElicitationRequestData,
        reply: async_channel::Sender<crate::elicitation::ElicitationDecision>,
        cx: &mut Context<Self>,
    ) {
        let root_sid = self.effective_root_session_id();
        if let Some(sid) = session_id
            && sid.0.as_ref() != root_sid
            && self.subagents.tree.contains(sid.0.as_ref())
        {
            let cid = sid.0.to_string();
            if let Some(child_view) = self.ensure_subagent_view(&cid, cx) {
                child_view.update(cx, |cv, cx| {
                    if let Some(prev) = cv.queue.pending_elicitation.take() {
                        let _ = prev
                            .reply
                            .try_send(crate::elicitation::ElicitationDecision::Cancel);
                    }
                    let at_bottom = cv.is_at_bottom();
                    cv.queue.pending_elicitation =
                        Some(PendingElicitation::new(request, reply, cx));
                    if at_bottom {
                        cv.scroll.follow_tail_on_overflow = true;
                    }
                    cv.remeasure_permission_rows();
                    cx.notify();
                });
                if let Some(rec) = self.subagents.tree.get_mut(&cid) {
                    rec.has_pending_approval = true;
                }
                self.sync_subagent_card_on_parent(&cid, cx);
                self.subagents.revision = self.subagents.revision.wrapping_add(1);
                let at_bottom = self.is_at_bottom();
                if at_bottom {
                    self.scroll.follow_tail_on_overflow = true;
                }
                self.remeasure_permission_rows();
                cx.emit(AgentAttentionRequested {
                    reason: AgentAttentionReason::PermissionRequested,
                    sound_enabled: self.notifications_enabled,
                });
                cx.notify();
                return;
            }
        }

        if let Some(prev) = self.queue.pending_elicitation.take() {
            let _ = prev
                .reply
                .try_send(crate::elicitation::ElicitationDecision::Cancel);
        }
        let at_bottom = self.is_at_bottom();
        self.queue.pending_elicitation = Some(PendingElicitation::new(request, reply, cx));
        if at_bottom {
            self.scroll.follow_tail_on_overflow = true;
        }
        self.sync_input_placeholder(cx);
        self.remeasure_permission_rows();
        cx.emit(AgentAttentionRequested {
            reason: AgentAttentionReason::PermissionRequested,
            sound_enabled: self.notifications_enabled,
        });
    }

    pub(crate) fn route_elicitation_completed(
        &mut self,
        elicitation_id: &str,
        cx: &mut Context<Self>,
    ) {
        let matches_root = self
            .queue
            .pending_elicitation
            .as_ref()
            .and_then(|e| e.url_elicitation_id())
            == Some(elicitation_id);
        if matches_root && let Some(elicit) = self.queue.pending_elicitation.take() {
            let _ = elicit
                .reply
                .try_send(crate::elicitation::ElicitationDecision::Accept(
                    BTreeMap::new(),
                ));
            self.sync_input_placeholder(cx);
            self.remeasure_permission_rows();
            let _ = self.dispatch_next_queued_if_ready(cx);
            return;
        }

        let child_ids: Vec<String> = self.subagents.views.keys().cloned().collect();
        for cid in child_ids {
            if let Some(child_view) = self.subagents.views.get(&cid).cloned() {
                let matched =
                    child_view.update(cx, |cv, cx| {
                        let matches = cv
                            .queue
                            .pending_elicitation
                            .as_ref()
                            .and_then(|e| e.url_elicitation_id())
                            == Some(elicitation_id);
                        if matches && let Some(elicit) = cv.queue.pending_elicitation.take() {
                            let _ = elicit.reply.try_send(
                                crate::elicitation::ElicitationDecision::Accept(BTreeMap::new()),
                            );
                            cv.remeasure_permission_rows();
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    });
                if matched {
                    self.sync_subagent_approval_state(&cid, cx);
                    return;
                }
            }
        }
    }

    pub(crate) fn route_fs_write(
        &mut self,
        session_id: Option<&SessionId>,
        path: &str,
        old_text: Option<String>,
        new_text: String,
        cx: &mut Context<Self>,
    ) {
        self.turn_diff.saw_fs_change_in_turn = true;
        let root_sid = self.effective_root_session_id();
        if let Some(sid) = session_id
            && sid.0.as_ref() != root_sid
            && let Some(child_view) = self.subagents.views.get(sid.0.as_ref()).cloned()
        {
            child_view.update(cx, |cv, cx| {
                let ops = cv.model.apply_fs_write(path, old_text, new_text);
                if !ops.is_empty() {
                    cv.apply_ops(ops);
                    cx.notify();
                }
            });
            self.schedule_live_turn_diff(cx);
            return;
        }

        let ops = self.model.apply_fs_write(path, old_text, new_text);
        self.apply_ops(ops);
        self.schedule_live_turn_diff(cx);
    }

    pub(crate) fn sync_subagent_approval_state(
        &mut self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(child_view) = self.subagents.views.get(session_id) else {
            return;
        };
        let has_pending = {
            let cv = child_view.read(cx);
            cv.queue.pending_permission.is_some() || cv.queue.pending_elicitation.is_some()
        };
        let changed = self.subagents.tree.get_mut(session_id).is_some_and(|rec| {
            let diff = rec.has_pending_approval != has_pending;
            rec.has_pending_approval = has_pending;
            diff
        });
        if changed {
            self.sync_subagent_card_on_parent(session_id, cx);
            self.subagents.revision = self.subagents.revision.wrapping_add(1);
            self.remeasure_permission_rows();
            cx.notify();
        }
    }

    /// Cancels a subagent's foreground work when permitted by `capabilities.cancel`.
    ///
    /// Per ACP v1 Cancellation rules:
    /// - Only sends `session/cancel` when `capabilities.cancel` is advertised.
    /// - Immediately resolves that child's own pending permission/elicitation requests
    ///   as cancelled and marks its unfinished tool calls locally as cancelled.
    /// - Does NOT immediately resolve descendants' pending requests until they report
    ///   `idle` with `stopReason: "cancelled"`.
    pub fn cancel_subagent(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let can_cancel = self
            .subagents
            .tree
            .get(session_id)
            .is_some_and(|r| r.can_cancel);
        if !can_cancel {
            return;
        }
        if let Some(tx) = &self.acp.cmd_tx {
            let _ = tx.try_send(AcpCommand::CancelSession(SessionId::new(
                session_id.to_string(),
            )));
        }
        if let Some(child_view) = self.subagents.views.get(session_id).cloned() {
            child_view.update(cx, |cv, cx| {
                let had_perm = cv.cancel_pending_prompts();
                let ops = cv.model.mark_unfinished_tools_cancelled();
                if !ops.is_empty() {
                    cv.apply_ops(ops);
                }
                if had_perm {
                    cv.remeasure_permission_rows();
                }
                cx.notify();
            });
        }
        if let Some(rec) = self.subagents.tree.get_mut(session_id) {
            rec.has_pending_approval = false;
        }
        self.sync_subagent_card_on_parent(session_id, cx);
        self.subagents.revision = self.subagents.revision.wrapping_add(1);
        self.remeasure_permission_rows();
        cx.notify();
    }

    /// Clears child subagent views that have replayed transcript items in `replay_buffer`
    /// before replaying history, preventing duplicated messages when reconnecting to a
    /// persisted session via `session/load`.
    pub(crate) fn prepare_subagents_for_replay(
        &mut self,
        replay_buffer: &[agent_client_protocol::v1::schema::SessionNotification],
        cx: &mut Context<Self>,
    ) -> HashMap<String, ReplayedSubagentSnapshot> {
        let root_sid = self.effective_root_session_id();
        let mut replayed_child_ids: HashSet<String> = HashSet::new();
        for notif in replay_buffer {
            let sid = notif.session_id.0.as_ref();
            if sid.is_empty() || sid == root_sid {
                continue;
            }
            if matches!(
                notif.update,
                SessionUpdate::UserMessageChunk(_)
                    | SessionUpdate::AgentMessageChunk(_)
                    | SessionUpdate::AgentThoughtChunk(_)
                    | SessionUpdate::ToolCall(_)
                    | SessionUpdate::ToolCallUpdate(_)
                    | SessionUpdate::Plan(_)
                    | SessionUpdate::CompactionUpdate(_)
                    | SessionUpdate::CompactionSummaryChunk(_)
                    | SessionUpdate::SessionMessage(_)
                    | SessionUpdate::SessionMessageChunk(_)
            ) && self.subagents.views.contains_key(sid)
            {
                replayed_child_ids.insert(sid.to_string());
            }
        }

        let mut snapshots = HashMap::with_capacity(replayed_child_ids.len());
        let affected_quote_ids: Vec<u64> = self
            .queue
            .inline_quote_drafts
            .iter()
            .filter_map(|d| {
                let sub = d.subagent.as_ref()?;
                (!sub.detached && replayed_child_ids.contains(&sub.subagent_session_id))
                    .then_some(d.id)
            })
            .collect();
        for draft_id in affected_quote_ids {
            self.detach_or_dismiss_inline_quote(draft_id, cx);
        }
        for sid in replayed_child_ids {
            if let Some(child_view) = self.subagents.views.get(&sid).cloned() {
                let snap = child_view.update(cx, |cv, cx| {
                    let (expanded_groups, expanded_tools) = cv.model.expanded_state_snapshot();
                    let tool_group_elapsed = cv.model.tool_group_elapsed_snapshot();
                    let turn_timestamps = cv.model.turn_timestamps_snapshot();
                    let tool_diffs = cv.model.tool_diffs_snapshot();
                    let user_images = cv.model.user_images_snapshot();
                    let selection = cv.snapshot_selection_for_replay();
                    cv.tool_blobs.in_flight.clear();
                    cv.tool_blobs.pending_review.clear();
                    cv.render_cache.clear_for_session_reset(&mut *cx);
                    let _ = cv.model.clear_for_replay();
                    ReplayedSubagentSnapshot {
                        expanded_groups,
                        expanded_tools,
                        tool_group_elapsed,
                        turn_timestamps,
                        tool_diffs,
                        user_images,
                        selection,
                    }
                });
                if let Some(rec) = self.subagents.tree.get_mut(&sid) {
                    rec.tool_count = 0;
                    rec.latest_activity = None;
                }
                snapshots.insert(sid, snap);
            }
        }
        snapshots
    }

    /// Restores preserved UI metadata (elapsed group times, diffs, images, timestamps,
    /// and expansion state) on child subagent views after `session/load` replay, and
    /// performs a single batched sync of cards, roles, and session message labels.
    pub(crate) fn finish_subagents_after_replay(
        &mut self,
        mut snapshots: HashMap<String, ReplayedSubagentSnapshot>,
        cx: &mut Context<Self>,
    ) {
        if self.subagents.tree.is_empty() && snapshots.is_empty() {
            return;
        }
        let all_ids: Vec<String> = self
            .subagents
            .tree
            .iter()
            .map(|r| r.session_id.clone())
            .collect();
        for sid in &all_ids {
            let _ = self.ensure_subagent_view(sid, cx);
        }
        for sid in &all_ids {
            if let Some(child_view) = self.subagents.views.get(sid).cloned() {
                let snap = snapshots.remove(sid);
                let (tool_count, latest_activity, info_title) = child_view.update(cx, |cv, cx| {
                    if let Some(snap) = snap {
                        cv.model.restore_tool_diffs(&snap.tool_diffs);
                        cv.model.restore_user_images(&snap.user_images);
                        cv.model.restore_turn_timestamps(&snap.turn_timestamps);
                        cv.model
                            .restore_tool_group_elapsed(&snap.tool_group_elapsed);
                        let _ = cv
                            .model
                            .restore_expanded_state(&snap.expanded_groups, &snap.expanded_tools);
                        cv.rehydrate_expanded_offloaded_tools(cx);
                        cv.restore_selection_after_replay(snap.selection);
                    }
                    let count = cv.model.items.len();
                    cv.apply_ops(vec![ListOp::Reset(count)]);
                    cx.notify();
                    let (tc, act) = cv.model.latest_activity_summary();
                    (tc, act, cv.model.session_info_title.clone())
                });
                if let Some(rec) = self.subagents.tree.get_mut(sid) {
                    rec.tool_count = tool_count;
                    rec.latest_activity = latest_activity;
                    if info_title.is_some() {
                        rec.session_info_title = info_title;
                    }
                }
            }
        }
        for sid in &all_ids {
            self.sync_child_role_state(sid, cx);
            // Root `list_state` will be reset once by caller right after replay completes.
            self.sync_subagent_card_on_parent_inner(sid, false, cx);
        }
        self.refresh_all_session_message_labels_inner(false, cx);
        self.subagents.revision = self.subagents.revision.wrapping_add(1);
    }

    /// Discards live subagent capabilities and active state when reconnecting via `load`/`resume`.
    pub(crate) fn discard_subagents_live_state_for_reconnect(&mut self, cx: &mut Context<Self>) {
        if self.subagents.tree.is_empty() {
            return;
        }
        self.subagents.tree.discard_live_state_for_reconnect();
        let ids: Vec<String> = self.subagents.views.keys().cloned().collect();
        for sid in ids {
            if let Some(child_view) = self.subagents.views.get(&sid).cloned() {
                child_view.update(cx, |cv, cx| {
                    let _ = cv.cancel_pending_prompts();
                    cv.model.config_options.clear();
                    cx.notify();
                });
            }
            self.sync_child_role_state(&sid, cx);
            self.sync_subagent_card_on_parent(&sid, cx);
        }
        self.subagents.revision = self.subagents.revision.wrapping_add(1);
    }

    /// Marks active subagents as `Disconnected` and clears capabilities on connection loss.
    pub(crate) fn handle_subagents_disconnected(&mut self, cx: &mut Context<Self>) {
        if self.subagents.tree.is_empty() {
            return;
        }
        self.subagents.tree.mark_disconnected();
        let ids: Vec<String> = self.subagents.views.keys().cloned().collect();
        for sid in ids {
            if let Some(child_view) = self.subagents.views.get(&sid).cloned() {
                child_view.update(cx, |cv, cx| {
                    let had_perm = cv.cancel_pending_prompts();
                    if had_perm {
                        cv.remeasure_permission_rows();
                    }
                    cx.notify();
                });
            }
            self.sync_child_role_state(&sid, cx);
            self.sync_subagent_card_on_parent(&sid, cx);
        }
        self.subagents.revision = self.subagents.revision.wrapping_add(1);
    }

    /// Cancels pending prompts across all descendants and releases child entities on shutdown.
    pub(crate) fn shutdown_subagents(&mut self, cx: &mut Context<Self>) {
        let views: Vec<Entity<ChatView>> = self.subagents.views.drain().map(|(_, v)| v).collect();
        for view in views {
            view.update(cx, |cv, cx| {
                let _ = cv.cancel_pending_prompts();
                cv.tool_blobs.in_flight.clear();
                cv.tool_blobs.pending_review.clear();
                cv.render_cache.clear_for_session_reset(&mut *cx);
            });
        }
        self.subagents.subscriptions.clear();
    }

    /// Prepares completed tool bodies for persistence across root and all child subagents.
    pub(crate) fn prepare_completed_tools_for_persistence_with_subagents(
        &mut self,
        skip_turn: Option<i32>,
        cx: &mut Context<Self>,
    ) -> Vec<PreparedToolBlob> {
        let mut blobs = self
            .model
            .prepare_completed_tools_for_persistence(skip_turn);
        let views: Vec<Entity<ChatView>> = self.subagents.views.values().cloned().collect();
        for child in views {
            let child_blobs = child.update(cx, |cv, _| {
                let child_skip = cv.model.active_streaming_turn_id();
                cv.model.prepare_completed_tools_for_persistence(child_skip)
            });
            blobs.extend(child_blobs);
        }
        blobs
    }

    /// Returns active streaming turn ids for child subagents so background compaction skips them.
    pub(crate) fn subagent_active_streaming_turns(&self, cx: &App) -> HashMap<String, i32> {
        let mut out = HashMap::new();
        for (sid, child) in &self.subagents.views {
            if let Some(turn_id) = child.read(cx).model.active_streaming_turn_id() {
                out.insert(sid.clone(), turn_id);
            }
        }
        out
    }

    /// Applies background-computed `body_blob` hashes back to root and matching child subagent views.
    pub(crate) fn apply_prepared_tool_hashes_with_subagents(
        &mut self,
        root_hashes: &[(u64, u64, String)],
        subagent_hashes: &[(String, Vec<(u64, u64, String)>)],
        cx: &mut Context<Self>,
    ) {
        self.model.apply_prepared_tool_hashes(root_hashes);
        for (sid, hashes) in subagent_hashes {
            if let Some(child) = self.subagents.views.get(sid).cloned() {
                child.update(cx, |cv, _| {
                    cv.model.apply_prepared_tool_hashes(hashes);
                });
            }
        }
    }

    /// Offloads collapsed tool bodies and releases persisted image base64 across root and subagents.
    pub(crate) fn offload_collapsed_tools_and_images_with_subagents(
        &mut self,
        skip_turn_id: Option<i32>,
        cx: &mut Context<Self>,
    ) {
        let evicted_ids = self.model.offload_collapsed_tools(skip_turn_id);
        self.evict_tool_multibuffers(&evicted_ids);
        self.model.release_persisted_image_base64();
        let views: Vec<Entity<ChatView>> = self.subagents.views.values().cloned().collect();
        for child in views {
            child.update(cx, |cv, _| {
                let child_skip = cv.model.active_streaming_turn_id();
                let child_evicted = cv.model.offload_collapsed_tools(child_skip);
                cv.evict_tool_multibuffers(&child_evicted);
                cv.model.release_persisted_image_base64();
            });
        }
    }

    /// Captures a [`PersistedChatSession`] including all announced subagent transcripts.
    pub fn to_persisted_session_with_subagents(&self, cx: &App) -> PersistedChatSession {
        let mut persisted = self.model.to_persisted_session();
        if self.subagents.tree.is_empty() {
            return persisted;
        }
        let mut subagents = Vec::with_capacity(self.subagents.tree.len());
        for rec in self.subagents.tree.iter() {
            let child_session = self
                .subagents
                .views
                .get(&rec.session_id)
                .map_or_default(|v| v.read(cx).model.to_persisted_session());
            let mut state = rec.state.clone();
            if state.is_active() {
                state = SubagentWorkState::Unconfirmed;
            }
            subagents.push(PersistedSubagentSession {
                session_id: rec.session_id.clone(),
                parent_session_id: rec.parent_session_id.clone(),
                title: rec.title.clone(),
                session_info_title: rec.session_info_title.clone(),
                description: rec.description.clone(),
                model_label: rec.model_label.clone(),
                cwd: rec.cwd.as_ref().map(|p| p.to_string_lossy().to_string()),
                state,
                order: rec.order,
                session: child_session,
            });
        }
        persisted.subagents = subagents;
        persisted
    }

    /// Restores persisted subagent metadata and transcripts into child [`ChatView`]s.
    pub fn restore_persisted_subagents(
        &mut self,
        subagents: Vec<PersistedSubagentSession>,
        cx: &mut Context<Self>,
    ) {
        if subagents.is_empty() {
            return;
        }
        // Pass 1: register all tree records before creating views / syncing cards so
        // nested grandchildren never fall back onto the root view if out of order.
        let mut sessions_to_restore: Vec<(String, PersistedChatSession)> =
            Vec::with_capacity(subagents.len());
        for entry in subagents {
            let sid = entry.session_id.clone();
            let rec = SubagentRecord {
                session_id: sid.clone(),
                parent_session_id: entry.parent_session_id,
                title: entry.title,
                session_info_title: entry.session_info_title,
                description: entry.description,
                model_label: entry.model_label,
                can_cancel: false,
                state: entry.state,
                cwd: entry.cwd.map(PathBuf::from),
                additional_directories: None,
                tool_count: 0,
                latest_activity: None,
                has_pending_approval: false,
                order: entry.order,
            };
            self.subagents.tree.restore_record(rec);
            sessions_to_restore.push((sid, entry.session));
        }

        // Pass 2: create child views and restore their models directly (zero JSON round-trip).
        for (sid, persisted_session) in sessions_to_restore {
            if let Some(child_view) = self.ensure_subagent_view(&sid, cx) {
                let (tool_count, latest_activity) = child_view.update(cx, |cv, cx| {
                    let restored = cv.model.restore_persisted_session(persisted_session);
                    cv.apply_ops(vec![restored.list_op]);
                    if !cv.model.items.is_empty() {
                        let total = cv.model.items.len() + 1;
                        cv.list_state =
                            ChatListState::new(total, ListAlignment::Bottom, CHAT_LIST_OVERDRAW)
                                .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);
                        cv.list_state
                            .set_smooth_scroll_enabled(cv.smooth_scroll_enabled);
                        cv.scroll.is_top_aligned = false;
                    }
                    cv.rehydrate_expanded_offloaded_tools(cx);
                    cx.notify();
                    cv.model.latest_activity_summary()
                });
                if let Some(rec) = self.subagents.tree.get_mut(&sid) {
                    rec.tool_count = tool_count;
                    rec.latest_activity = latest_activity;
                }
            }
        }

        // Pass 3: sync role state, parent cards, and session message labels once.
        let ids: Vec<String> = self
            .subagents
            .tree
            .iter()
            .map(|r| r.session_id.clone())
            .collect();
        for sid in &ids {
            self.sync_child_role_state(sid, cx);
            self.sync_subagent_card_on_parent(sid, cx);
        }
        self.refresh_all_session_message_labels(cx);
        self.subagents.revision = self.subagents.revision.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn propagate_avatar_size_to_subagents(&self, size: f32, cx: &mut Context<Self>) {
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| cv.set_avatar_size(size, cx));
        }
    }

    pub(crate) fn propagate_avatars_to_subagents(&self, cx: &mut Context<Self>) {
        let user_av = self.avatars.user_avatar.clone();
        let user_bytes = self.avatars.user_avatar_bytes.clone();
        let agent_av = self.avatars.agent_avatar.clone();
        let agent_bytes = self.avatars.agent_avatar_bytes.clone();
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| {
                cv.avatars.user_avatar.clone_from(&user_av);
                cv.avatars.user_avatar_bytes.clone_from(&user_bytes);
                cv.avatars.agent_avatar.clone_from(&agent_av);
                cv.avatars.agent_avatar_bytes.clone_from(&agent_bytes);
                cx.notify();
            });
        }
    }

    pub(crate) fn propagate_notifications_to_subagents(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| {
                if cv.notifications_enabled != enabled {
                    cv.notifications_enabled = enabled;
                    cx.notify();
                }
            });
        }
    }

    pub(crate) fn propagate_theme_to_subagents(&self, theme: &ChatTheme, cx: &mut Context<Self>) {
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| cv.set_theme(theme.clone(), cx));
        }
    }

    pub(crate) fn propagate_layout_widths_to_subagents(
        &self,
        widths: ChatLayoutWidths,
        cx: &mut Context<Self>,
    ) {
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| cv.set_layout_widths(widths, cx));
        }
    }

    pub(crate) fn propagate_smooth_scroll_to_subagents(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| cv.set_smooth_scroll(enabled, cx));
        }
    }

    pub(crate) fn propagate_external_image_viewer_to_subagents(
        &self,
        external: bool,
        cx: &mut Context<Self>,
    ) {
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| cv.set_external_image_viewer(external, cx));
        }
    }

    pub(crate) fn propagate_file_icons_to_subagents(
        &self,
        renderer: Option<&RenderFileIconFn>,
        painter: Option<&aera_multibuffer::PaintFileIconFn>,
        cx: &mut Context<Self>,
    ) {
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| {
                cv.set_file_icon_providers(renderer.cloned(), painter.cloned(), cx);
            });
        }
    }

    pub(crate) fn propagate_tool_blob_loader_to_subagents(
        &self,
        loader: Option<&crate::agent_panel::LoadToolBlobFn>,
        cx: &mut Context<Self>,
    ) {
        for child in self.subagents.views.values() {
            child.update(cx, |cv, cx| cv.set_tool_blob_loader(loader.cloned(), cx));
        }
    }
}
