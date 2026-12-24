use super::*;
use crate::model::{
    PersistedChatSession, PersistedSubagentSession, SubagentCardBlock, SubagentRecord,
    SubagentSummary, SubagentTree, SubagentWorkState, extract_referenced_sessions,
};

/// Navigation request emitted by [`ChatView`] when the user clicks a subagent card,
/// breadcrumb, running-subagents pill, or the `←` back button inside a subagent view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentNavigateRequested {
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
    pub parent_title: String,
    pub breadcrumbs: Vec<(Option<String>, String)>,
    pub state: SubagentWorkState,
    pub can_cancel: bool,
    pub effective_cwd: Option<PathBuf>,
    pub differs_from_parent_cwd: bool,
    pub root_chat: WeakEntity<ChatView>,
}

/// Host-side registry of announced subagents owned by a root [`ChatView`].
#[derive(Default)]
pub(crate) struct SubagentHostState {
    pub(crate) tree: SubagentTree,
    pub(crate) views: HashMap<String, Entity<ChatView>>,
    pub(crate) subscriptions: HashMap<String, Vec<Subscription>>,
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
    pub fn subagent_summaries(&self) -> Vec<SubagentSummary> {
        self.subagents.tree.preorder_summaries(
            self.model.session_id.0.as_ref(),
            self.turn_diff.working_dir.as_deref(),
        )
    }

    #[must_use]
    pub(crate) fn active_subagent_pills(&self) -> Vec<(String, String, SubagentWorkState, bool)> {
        self.subagents
            .tree
            .active_records()
            .into_iter()
            .map(|rec| {
                (
                    rec.session_id.clone(),
                    rec.display_title(),
                    rec.state.clone(),
                    rec.has_pending_approval,
                )
            })
            .collect()
    }

    /// Returns `(child_session_id, child_title, child_chat)` for the first subagent currently
    /// awaiting a permission decision, so the parent composer can mirror it.
    pub(crate) fn first_pending_subagent_permission(
        &self,
        cx: &App,
    ) -> Option<(String, String, Entity<ChatView>)> {
        for rec in self.subagents.tree.iter() {
            if let Some(child) = self.subagents.views.get(&rec.session_id)
                && child.read(cx).queue.pending_permission.is_some()
            {
                return Some((rec.session_id.clone(), rec.display_title(), child.clone()));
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

    /// Sends a quote selected inside a read-only subagent view into the root parent's composer.
    pub(crate) fn forward_quote_to_root_parent(&self, quote_markdown: &str, cx: &mut App) {
        let Some(ref role) = self.subagent_role else {
            return;
        };
        let root = role.root_chat.clone();
        let label = role.title.clone();
        let prefixed = format!("> From subagent **{label}**:\n{quote_markdown}\n\n");
        let _ = root.update(cx, |root_view, cx| {
            root_view.input_state.update(cx, |input, cx| {
                let existing = input.value();
                if existing.is_empty() {
                    input.set_value(prefixed, cx);
                } else {
                    input.set_value(format!("{existing}\n{prefixed}"), cx);
                }
            });
            root_view.show_toast(format!("Quoted from \"{label}\" into parent"), cx);
            cx.notify();
        });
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
        let root_sid = self.model.session_id.0.as_ref();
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

        Some(SubagentRoleState {
            session_id: rec.session_id.clone(),
            parent_session_id: rec.parent_session_id.clone(),
            root_session_id: root_sid.to_string(),
            title: rec.display_title(),
            description: rec.description.clone(),
            parent_title,
            breadcrumbs,
            state: rec.state.clone(),
            can_cancel: rec.can_cancel,
            effective_cwd,
            differs_from_parent_cwd,
            root_chat: cx.weak_entity(),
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
        let sub_att = cx.subscribe(&child, |_, _, ev: &AgentAttentionRequested, cx| {
            cx.emit(*ev);
        });
        let sub_nav = cx.subscribe(&child, |_, _, ev: &SubagentNavigateRequested, cx| {
            cx.emit(ev.clone());
        });
        let sid_owned = session_id.to_string();
        let sub_obs = cx.observe(&child, move |this, _, cx| {
            this.sync_subagent_approval_state(&sid_owned, cx);
        });

        self.subagents.subscriptions.insert(
            session_id.to_string(),
            vec![
                sub_review, sub_img, sub_md, sub_file, sub_att, sub_nav, sub_obs,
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
            cwd: diff_cwd,
            state: rec.state.clone(),
            can_cancel: rec.can_cancel,
            has_pending_approval: rec.has_pending_approval,
            tool_count: rec.tool_count,
            latest_activity: rec.latest_activity.clone(),
        })
    }

    fn sync_subagent_card_on_parent(&mut self, child_session_id: &str, cx: &mut Context<Self>) {
        let Some(card) = self.build_card_for_subagent(child_session_id) else {
            return;
        };
        let Some(parent_sid) = self
            .subagents
            .tree
            .get(child_session_id)
            .map(|r| r.parent_session_id.clone())
        else {
            return;
        };
        let root_sid = self.model.session_id.0.as_ref();
        if parent_sid == root_sid
            || parent_sid.is_empty()
            || !self.subagents.views.contains_key(&parent_sid)
        {
            let ops = self.model.upsert_subagent_card(card);
            if !ops.is_empty() {
                self.apply_ops(ops);
            }
        } else if let Some(parent_view) = self.subagents.views.get(&parent_sid).cloned() {
            parent_view.update(cx, |pv, cx| {
                let ops = pv.model.upsert_subagent_card(card);
                if !ops.is_empty() {
                    pv.apply_ops(ops);
                    cx.notify();
                }
            });
        }
    }

    fn sync_child_role_state(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(role) = self.build_role_state(session_id, cx) else {
            return;
        };
        let is_streaming = role.state.is_running();
        let status_text = role.state.short_label().to_string();
        let working_dir = role.effective_cwd.clone();
        if let Some(child) = self.subagents.views.get(session_id).cloned() {
            child.update(cx, |cv, cx| {
                cv.subagent_role = Some(role);
                cv.model.is_streaming = is_streaming;
                cv.model.status_text = status_text;
                cv.turn_diff.working_dir = working_dir;
                cx.notify();
            });
        }
    }

    fn refresh_all_session_message_labels(&mut self, cx: &mut Context<Self>) {
        let root_sid = self.model.session_id.0.to_string();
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
        let ops = self.model.refresh_session_message_labels(resolve);
        if !ops.is_empty() {
            self.apply_ops(ops);
        }
        let views: Vec<Entity<ChatView>> = self.subagents.views.values().cloned().collect();
        for view in views {
            view.update(cx, |cv, cx| {
                let ops = cv.model.refresh_session_message_labels(resolve);
                if !ops.is_empty() {
                    cv.apply_ops(ops);
                    cx.notify();
                }
            });
        }
    }

    /// Routes an incoming `SessionNotification` either to the root session, to a `SubagentUpdate`
    /// ownership patch, or to the addressed child subagent [`ChatView`].
    pub(crate) fn route_acp_notification(
        &mut self,
        notif: agent_client_protocol::v1::schema::SessionNotification,
        is_historical: bool,
        cx: &mut Context<Self>,
    ) {
        let notif_sid = notif.session_id.0.to_string();
        let root_sid = self.model.session_id.0.as_ref().to_string();

        if let SessionUpdate::SubagentUpdate(ref upd) = notif.update {
            let parent_sid = if notif_sid.is_empty() {
                root_sid.clone()
            } else {
                notif_sid.clone()
            };
            let Ok(outcome) = self
                .subagents
                .tree
                .apply_update(&parent_sid, upd, is_historical)
            else {
                return;
            };
            let child_sid = outcome.session_id.clone();
            let _ = self.ensure_subagent_view(&child_sid, cx);
            self.sync_child_role_state(&child_sid, cx);
            // Also refresh descendant breadcrumbs/cwd if this node has children.
            for desc in self.subagents.tree.descendant_ids(&child_sid) {
                self.sync_child_role_state(&desc, cx);
            }

            if outcome.became_cancelled
                && let Some(child_view) = self.subagents.views.get(&child_sid).cloned()
            {
                child_view.update(cx, |cv, cx| {
                    let _ = cv.cancel_pending_prompts();
                    let ops = cv.model.mark_unfinished_tools_cancelled();
                    if !ops.is_empty() {
                        cv.apply_ops(ops);
                    }
                    cx.notify();
                });
                if let Some(rec) = self.subagents.tree.get_mut(&child_sid) {
                    rec.has_pending_approval = false;
                }
                self.remeasure_permission_rows();
            }

            self.sync_subagent_card_on_parent(&child_sid, cx);
            self.refresh_all_session_message_labels(cx);
            self.subagents.revision = self.subagents.revision.wrapping_add(1);
            self.model.metadata_revision = self.model.metadata_revision.wrapping_add(1);
            if !is_historical {
                self.remeasure_composer_row();
            }
            cx.notify();
            return;
        }

        let is_child_target = !notif_sid.is_empty()
            && notif_sid != root_sid
            && self.subagents.tree.contains(&notif_sid);

        if is_child_target {
            let live_diff_trigger = !is_historical
                && !self.turn_diff.external_watcher_active
                && self.should_trigger_live_diff(&notif.update);
            let referenced = extract_referenced_sessions(&notif.update);
            let is_config_opt = matches!(notif.update, SessionUpdate::ConfigOptionUpdate(_));
            if let Some(child_view) = self.ensure_subagent_view(&notif_sid, cx) {
                let (tool_count, latest_activity, info_title) = child_view.update(cx, |cv, cx| {
                    let was_replaying = is_historical;
                    cv.model.set_replaying(was_replaying);
                    let ops = cv.model.apply_acp_notification(notif);
                    cv.model.set_replaying(false);
                    // Per ACP: historical `config_option_update` before `session/load` response
                    // MUST NOT be presented as confirmed current configuration.
                    if is_historical && is_config_opt {
                        cv.model.config_options.clear();
                    }
                    if !ops.is_empty() {
                        cv.apply_ops(ops);
                    }
                    cv.drain_pending_snapshot_ops(cx);
                    cx.notify();
                    let (tc, act) = cv.model.latest_activity_summary();
                    (tc, act, cv.model.session_info_title.clone())
                });

                if let Some(rec) = self.subagents.tree.get_mut(&notif_sid) {
                    rec.tool_count = tool_count;
                    rec.latest_activity = latest_activity;
                    if rec.session_info_title != info_title {
                        rec.session_info_title = info_title;
                    }
                }
                self.sync_child_role_state(&notif_sid, cx);
                self.sync_subagent_card_on_parent(&notif_sid, cx);
                for ref_sid in referenced {
                    if self.subagents.tree.contains(&ref_sid) {
                        self.sync_subagent_card_on_parent(&ref_sid, cx);
                    }
                }
                self.refresh_all_session_message_labels(cx);
                self.subagents.revision = self.subagents.revision.wrapping_add(1);
                self.model.metadata_revision = self.model.metadata_revision.wrapping_add(1);
                if live_diff_trigger {
                    self.turn_diff.saw_fs_change_in_turn = true;
                    self.schedule_live_turn_diff(cx);
                }
                cx.notify();
            }
            return;
        }

        // Root session notification.
        let referenced = extract_referenced_sessions(&notif.update);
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
        if !is_historical {
            let root_sid_now = self.model.session_id.0.to_string();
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
        let root_sid = self.model.session_id.0.as_ref();
        if let Some(sid) = session_id
            && sid.0.as_ref() != root_sid
            && self.subagents.tree.contains(sid.0.as_ref())
        {
            let cid = sid.0.to_string();
            if let Some(child_view) = self.ensure_subagent_view(&cid, cx) {
                child_view.update(cx, |cv, cx| {
                    let at_bottom = cv.is_at_bottom();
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

        let at_bottom = self.is_at_bottom();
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
        let root_sid = self.model.session_id.0.as_ref();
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
        let root_sid = self.model.session_id.0.as_ref();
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

    /// Cancels pending prompts across all descendants when closing the parent session.
    pub(crate) fn shutdown_subagents(&mut self, cx: &mut Context<Self>) {
        let views: Vec<Entity<ChatView>> = self.subagents.views.values().cloned().collect();
        for view in views {
            view.update(cx, |cv, cx| {
                let _ = cv.cancel_pending_prompts();
                cv.render_cache.clear_for_session_reset(&mut *cx);
            });
        }
        self.subagents.subscriptions.clear();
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
        for entry in subagents {
            let sid = entry.session_id.clone();
            let rec = SubagentRecord {
                session_id: sid.clone(),
                parent_session_id: entry.parent_session_id,
                title: entry.title,
                session_info_title: entry.session_info_title,
                description: entry.description,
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
            if let Some(child_view) = self.ensure_subagent_view(&sid, cx) {
                let json =
                    serde_json::to_string(&entry.session).unwrap_or_else(|_| "[]".to_string());
                let (tool_count, latest_activity) = child_view.update(cx, |cv, cx| {
                    let op = cv.model.restore_items(&json);
                    cv.apply_ops(vec![op]);
                    cx.notify();
                    cv.model.latest_activity_summary()
                });
                if let Some(rec) = self.subagents.tree.get_mut(&sid) {
                    rec.tool_count = tool_count;
                    rec.latest_activity = latest_activity;
                }
                self.sync_child_role_state(&sid, cx);
                self.sync_subagent_card_on_parent(&sid, cx);
            }
        }
        self.refresh_all_session_message_labels(cx);
        self.subagents.revision = self.subagents.revision.wrapping_add(1);
        cx.notify();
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
