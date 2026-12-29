use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use super::*;

const SESSIONS_SEARCH_DEBOUNCE: Duration = Duration::from_millis(80);

enum SavedListEntry {
    LiveRemote(RemoteActiveSessionInfo),
    Saved {
        index: usize,
        id: String,
        snippet: Option<String>,
    },
}

#[derive(Clone)]
struct RunningRowInfo {
    id: usize,
    avatar: Option<Arc<Image>>,
    streaming: bool,
    connecting: bool,
}

impl AgentPanel {
    pub(super) fn toggle_sessions_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_search_open = !self.sessions_search_open;
        if self.sessions_search_open {
            let focus = self.sessions_search.focus_handle(cx);
            window.focus(&focus, cx);
            self.schedule_sessions_search(false, cx);
        } else {
            self.sessions_search_pending = None;
            self.sessions_search_task = None;
            self.sessions_search
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    pub(super) fn close_sessions_search(&mut self, cx: &mut Context<Self>) {
        if !self.sessions_search_open {
            return;
        }
        self.sessions_search_open = false;
        self.sessions_search_pending = None;
        self.sessions_search_task = None;
        self.sessions_search
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    fn contains_icase(haystack: &str, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }
        if haystack.is_ascii() && query_lower.is_ascii() {
            let q = query_lower.as_bytes();
            haystack
                .as_bytes()
                .windows(q.len())
                .any(|w| w.eq_ignore_ascii_case(q))
        } else {
            haystack.to_lowercase().contains(query_lower)
        }
    }

    fn sessions_search_key(&self, query: &str, cx: &App) -> SessionsSearchKey {
        let store_ref = self.store.read(cx);
        let all_saved = store_ref.saved_sessions();
        SessionsSearchKey {
            query: query.to_string(),
            show_all: store_ref.show_all_projects_sessions(),
            saved_len: all_saved.len(),
            top_id: all_saved.first().map(|s| s.id.clone()),
            top_updated: all_saved.first().map_or(0, |s| s.updated_at),
        }
    }

    pub(super) fn schedule_sessions_search(&mut self, debounce: bool, cx: &mut Context<Self>) {
        if !self.sessions_search_open {
            self.sessions_search_pending = None;
            self.sessions_search_task = None;
            return;
        }
        let query = self.sessions_search.read(cx).value().trim().to_lowercase();
        if query.is_empty() {
            self.sessions_search_pending = None;
            self.sessions_search_task = None;
            return;
        }
        let key = self.sessions_search_key(&query, cx);
        if self
            .sessions_search_cache
            .as_ref()
            .is_some_and(|cached| cached.key == key)
        {
            self.sessions_search_pending = None;
            self.sessions_search_task = None;
            return;
        }
        if self.sessions_search_pending.as_ref() == Some(&key) {
            return;
        }
        let Some((search_fn, cwds)) = self.store.read(cx).search_saved_session_snippets_job()
        else {
            self.sessions_search_pending = None;
            self.sessions_search_task = None;
            return;
        };

        self.sessions_search_pending = Some(key.clone());
        let bg = cx.background_executor().clone();
        self.sessions_search_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                bg.timer(SESSIONS_SEARCH_DEBOUNCE).await;
            }
            let query_bg = key.query.clone();
            let results: HashMap<String, String> = bg
                .spawn(async move { search_fn(&cwds, &query_bg).into_iter().collect() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.sessions_search_pending.as_ref() == Some(&key) {
                    this.sessions_search_pending = None;
                    this.sessions_search_cache = Some(CachedSessionsSearch {
                        key,
                        snippets: Rc::new(results),
                    });
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn cached_session_snippets(
        &self,
        query: &str,
        cx: &App,
    ) -> Option<Rc<HashMap<String, String>>> {
        let key = self.sessions_search_key(query, cx);
        self.sessions_search_cache
            .as_ref()
            .filter(|cached| cached.key == key)
            .map(|cached| Rc::clone(&cached.snippets))
    }

    fn remote_live_badge_label(info: &RemoteActiveSessionInfo) -> (&'static str, bool) {
        if info.status == RemoteSessionLiveStatus::NeedsAttention || info.pending_permissions > 0 {
            ("Live · Needs approval", true)
        } else if info.status == RemoteSessionLiveStatus::Connecting {
            ("Live · Connecting…", true)
        } else {
            ("Live", false)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_live_remote_session_row(
        ix: usize,
        info: &RemoteActiveSessionInfo,
        panel_entity: &Entity<Self>,
        store_ref: &AgentSessionStore,
        armed_action: Option<&ArmedSessionAction>,
        show_all: bool,
        suppress_hover: bool,
        theme: &ChatTheme,
    ) -> AnyElement {
        let hover_bg = theme.hover;
        let hover_strong = theme.hover_strong;
        let danger_bg = theme.danger.opacity(0.18);
        let danger_hover_bg = theme.danger.opacity(0.28);

        let short_id: String = info.session_id.chars().take(8).collect();
        let saved_meta = store_ref.saved_session_meta(&info.session_id);
        let (agent_name, profile_opt) = store_ref.resolve_remote_agent_label(info);
        let title = store_ref
            .custom_title_for(&info.session_id)
            .map(str::to_string)
            .or_else(|| saved_meta.and_then(|m| crate::model::clean_saved_session_title(&m.title)))
            .unwrap_or_else(|| format!("{agent_name} · {short_id}"));
        let host_label = if info.host_label.is_empty() {
            info.host_id.as_str()
        } else {
            info.host_label.as_str()
        };

        let mut meta_line = match profile_opt.as_deref() {
            Some(profile) => format!("{agent_name} ({profile}) · {host_label}"),
            None => format!("{agent_name} · {host_label}"),
        };
        if show_all && !info.remote_cwd.is_empty() {
            let project = std::path::Path::new(&info.remote_cwd)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&info.remote_cwd);
            meta_line = format!("{meta_line} · {project}");
        }
        let (live_label, is_accent) = Self::remote_live_badge_label(info);
        let live_color = if is_accent {
            theme.accent
        } else {
            theme.success
        };
        let info_for_click = info.clone();
        let host_id_for_kill = info.host_id.clone();
        let session_id_for_kill = info.session_id.clone();
        let is_kill_armed = matches!(
            armed_action,
            Some(ArmedSessionAction::KillRemote { host_id, session_id })
                if host_id == &info.host_id && session_id == &info.session_id
        );
        let panel_click = panel_entity.clone();
        let panel_kill = panel_entity.clone();

        div()
            .id(("live-remote-session-row", ix))
            .group("saved-row")
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .cursor(if suppress_hover {
                CursorStyle::Arrow
            } else {
                CursorStyle::PointingHand
            })
            .when(!suppress_hover, |d| d.hover(move |s| s.bg(hover_bg)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .on_click(move |_, window, cx| {
                let info = info_for_click.clone();
                panel_click.update(cx, |this, cx| {
                    this.open_remote_active_session(&info, window, cx);
                });
            })
            .child(Self::render_avatar_with_status(
                store_ref.agent_avatar(&info.agent_id),
                &info.session_id,
                "saved-live-remote-aura",
                36.0,
                theme.bg,
                info.status.is_busy(),
                theme,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .w_full()
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(aera_ui::rem_px(11.))
                            .text_color(theme.muted)
                            .truncate()
                            .child(meta_line),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(aera_ui::rem_px(10.5))
                            .text_color(theme.dim)
                            .child(div().font(aera_ui::monospace_font()).child(short_id))
                            .child("·")
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(live_color)
                                    .child(live_label),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id(("kill-live-remote-session", ix))
                            .w(px(20.))
                            .h(px(20.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .tooltip(move |_, cx| {
                                HeaderTooltip::new(
                                    if is_kill_armed {
                                        "Click again to stop remote agent"
                                    } else {
                                        "Stop Remote Agent"
                                    },
                                    cx,
                                )
                            })
                            .when(!is_kill_armed && !suppress_hover, |b| {
                                b.opacity(0.0)
                                    .group_hover("saved-row", |s| s.opacity(1.0))
                                    .hover(move |s| s.bg(hover_strong))
                            })
                            .when(!is_kill_armed && suppress_hover, |b| b.opacity(0.0))
                            .when(is_kill_armed, |b| {
                                b.opacity(1.0)
                                    .bg(danger_bg)
                                    .hover(move |s| s.bg(danger_hover_bg))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                panel_kill.update(cx, |this, cx| {
                                    this.handle_kill_remote_session_click(
                                        &host_id_for_kill,
                                        &session_id_for_kill,
                                        cx,
                                    );
                                });
                            })
                            .child(
                                svg()
                                    .data(CLOSE_SVG)
                                    .size(aera_ui::icon_px(12.))
                                    .flex_shrink_0()
                                    .text_color(if is_kill_armed {
                                        theme.danger
                                    } else {
                                        theme.muted
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn render_saved_session_row(
        ix: usize,
        item: &SavedAgentSession,
        snippet: Option<String>,
        panel_entity: &Entity<Self>,
        store_ref: &AgentSessionStore,
        running_by_pid: &HashMap<String, RunningRowInfo>,
        remote_live_by_pid: &HashMap<String, RemoteActiveSessionInfo>,
        worktree_by_path: &HashMap<PathBuf, String>,
        armed_action: Option<&ArmedSessionAction>,
        show_all: bool,
        suppress_hover: bool,
        theme: &ChatTheme,
    ) -> AnyElement {
        let hover_bg = theme.hover;
        let hover_strong = theme.hover_strong;
        let danger_bg = theme.danger.opacity(0.18);
        let danger_hover_bg = theme.danger.opacity(0.28);

        let display_title = crate::model::clean_saved_session_title(&item.title);
        let running_info = running_by_pid.get(item.id.as_str()).cloned();
        let running_session_id = running_info.as_ref().map(|r| r.id);
        let remote_live = remote_live_by_pid.get(item.id.as_str());
        let short_id: String = item.id.chars().take(8).collect();
        let agent_line = if item.profile.is_empty() || item.profile == "Default" {
            item.agent_name.clone()
        } else {
            format!("{} ({})", item.agent_name, item.profile)
        };
        let mut where_parts: Vec<String> = Vec::new();
        let mut wt_branch_label: Option<String> = None;
        if let Some(ref hid) = item.remote_host_id {
            let host_label = store_ref.remote_host_label(hid).unwrap_or(hid.as_str());
            where_parts.push(host_label.to_string());
        } else if let Some(info) = remote_live {
            let host_label = if info.host_label.is_empty() {
                info.host_id.as_str()
            } else {
                info.host_label.as_str()
            };
            where_parts.push(host_label.to_string());
        }
        if !item.cwd.is_empty() {
            let cwd_path = std::path::Path::new(&item.cwd);
            let wt_branch = worktree_by_path
                .get(cwd_path)
                .map(String::as_str)
                .or_else(|| {
                    item.cwd
                        .contains("/worktrees/")
                        .then(|| cwd_path.file_name().and_then(|n| n.to_str()))
                        .flatten()
                });
            if let Some(branch) = wt_branch {
                wt_branch_label = Some(branch.to_string());
            } else if show_all {
                let project = cwd_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&item.cwd);
                where_parts.push(project.to_string());
            }
        }
        let where_prefix = (!where_parts.is_empty()).then(|| where_parts.join(" · "));
        let time_line = format!("{short_id} · {}", format_relative_time(item.updated_at));
        let saved_id_for_click = item.id.clone();
        let remote_live_for_click = remote_live.cloned();
        let remote_kill_target =
            remote_live.map(|info| (info.host_id.clone(), info.session_id.clone()));
        let remote_badge = remote_live.map(Self::remote_live_badge_label);
        let remote_avatar_info =
            remote_live.map(|info| (info.session_id.clone(), info.status.is_busy()));
        let id_for_delete = item.id.clone();
        let is_close_armed = running_session_id
            .is_some_and(|sid| armed_action == Some(&ArmedSessionAction::CloseRunning(sid)));
        let is_kill_armed = remote_kill_target.as_ref().is_some_and(|(h, s)| {
            matches!(
                armed_action,
                Some(ArmedSessionAction::KillRemote { host_id, session_id })
                    if host_id == h && session_id == s
            )
        });
        let is_delete_armed = matches!(
            armed_action,
            Some(ArmedSessionAction::DeleteSaved(pid)) if pid == &item.id
        );
        let panel_click = panel_entity.clone();
        let panel_close = panel_entity.clone();
        let panel_kill = panel_entity.clone();
        let panel_delete = panel_entity.clone();

        div()
            .id(("saved-session-row", ix))
            .group("saved-row")
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .cursor(if suppress_hover {
                CursorStyle::Arrow
            } else {
                CursorStyle::PointingHand
            })
            .when(!suppress_hover, |d| d.hover(move |s| s.bg(hover_bg)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .on_click(move |_, window, cx| {
                panel_click.update(cx, |this, cx| {
                    this.armed_session_action = None;
                    if let Some(ref info) = remote_live_for_click {
                        this.open_remote_active_session(info, window, cx);
                        return;
                    }
                    let target = this
                        .store
                        .read(cx)
                        .saved_sessions()
                        .iter()
                        .find(|s| s.id == saved_id_for_click)
                        .cloned();
                    if let Some(saved_item) = target {
                        let new_id = this.store.update(cx, |store, cx| {
                            store.restore_saved_session(&saved_item, window, cx)
                        });
                        this.active_session = Some(new_id);
                        this.last_selected = Some(new_id);
                        cx.notify();
                    }
                });
            })
            .when_some(running_info, |d, info| {
                d.child(Self::render_avatar_with_status(
                    info.avatar,
                    info.id,
                    "saved-session-aura",
                    36.0,
                    theme.bg,
                    info.streaming || info.connecting,
                    theme,
                ))
            })
            .when(
                running_session_id.is_none() && remote_avatar_info.is_some(),
                |d| {
                    if let Some((sid, busy)) = remote_avatar_info {
                        d.child(Self::render_avatar_with_status(
                            store_ref.agent_avatar(&item.agent_id),
                            sid,
                            "saved-remote-aura",
                            36.0,
                            theme.bg,
                            busy,
                            theme,
                        ))
                    } else {
                        d
                    }
                },
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .w_full()
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .truncate()
                            .child(
                                display_title
                                    .unwrap_or_else(|| format!("{} · {short_id}", item.agent_name)),
                            ),
                    )
                    .when_some(snippet, |d, snip| {
                        d.child(
                            div()
                                .w_full()
                                .text_size(aera_ui::rem_px(11.))
                                .text_color(theme.accent)
                                .truncate()
                                .child(snip),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(aera_ui::rem_px(11.))
                            .text_color(theme.muted)
                            .child(div().flex_shrink_0().child(agent_line))
                            .when_some(item.role_name.clone(), |d, rname| {
                                d.child(Self::render_session_role_badge(
                                    SharedString::from(rname),
                                    theme,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(aera_ui::rem_px(10.5))
                            .text_color(theme.dim)
                            .when_some(where_prefix, |d, loc| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .text_color(theme.muted)
                                        .truncate()
                                        .child(loc),
                                )
                                .child(div().flex_shrink_0().child("·"))
                            })
                            .when_some(wt_branch_label, |d, branch| {
                                d.child(
                                    svg()
                                        .data(GIT_BRANCH_SVG)
                                        .size(aera_ui::icon_px(10.5))
                                        .flex_shrink_0()
                                        .text_color(theme.muted),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_color(theme.muted)
                                        .truncate()
                                        .child(branch),
                                )
                                .child(div().flex_shrink_0().child("·"))
                            })
                            .child(div().flex_shrink_0().child(time_line))
                            .when_some(remote_badge, |d, (label, is_accent)| {
                                let color = if is_accent {
                                    theme.accent
                                } else {
                                    theme.success
                                };
                                d.child(div().flex_shrink_0().child("·")).child(
                                    div()
                                        .flex_shrink_0()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(color)
                                        .child(label),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .when_some(running_session_id, |d, running_id| {
                        d.child(
                            div()
                                .id(("close-running-session", ix))
                                .w(px(20.))
                                .h(px(20.))
                                .rounded(px(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor(CursorStyle::PointingHand)
                                .tooltip(move |_, cx| {
                                    HeaderTooltip::new(
                                        if is_close_armed {
                                            "Click again to close agent"
                                        } else {
                                            "Close Running Agent"
                                        },
                                        cx,
                                    )
                                })
                                .when(!is_close_armed && !suppress_hover, |b| {
                                    b.opacity(0.0)
                                        .group_hover("saved-row", |s| s.opacity(1.0))
                                        .hover(move |s| s.bg(hover_strong))
                                })
                                .when(!is_close_armed && suppress_hover, |b| b.opacity(0.0))
                                .when(is_close_armed, |b| {
                                    b.opacity(1.0)
                                        .bg(danger_bg)
                                        .hover(move |s| s.bg(danger_hover_bg))
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    panel_close.update(cx, |this, cx| {
                                        this.handle_close_running_session_click(running_id, cx);
                                    });
                                })
                                .child(
                                    svg()
                                        .data(CLOSE_SVG)
                                        .size(aera_ui::icon_px(12.))
                                        .flex_shrink_0()
                                        .text_color(if is_close_armed {
                                            theme.danger
                                        } else {
                                            theme.muted
                                        }),
                                ),
                        )
                    })
                    .when_some(remote_kill_target, |d, (host_id, remote_sid)| {
                        d.child(
                            div()
                                .id(("kill-remote-saved-session", ix))
                                .w(px(20.))
                                .h(px(20.))
                                .rounded(px(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor(CursorStyle::PointingHand)
                                .tooltip(move |_, cx| {
                                    HeaderTooltip::new(
                                        if is_kill_armed {
                                            "Click again to stop remote agent"
                                        } else {
                                            "Stop Remote Agent"
                                        },
                                        cx,
                                    )
                                })
                                .when(!is_kill_armed && !suppress_hover, |b| {
                                    b.opacity(0.0)
                                        .group_hover("saved-row", |s| s.opacity(1.0))
                                        .hover(move |s| s.bg(hover_strong))
                                })
                                .when(!is_kill_armed && suppress_hover, |b| b.opacity(0.0))
                                .when(is_kill_armed, |b| {
                                    b.opacity(1.0)
                                        .bg(danger_bg)
                                        .hover(move |s| s.bg(danger_hover_bg))
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    panel_kill.update(cx, |this, cx| {
                                        this.handle_kill_remote_session_click(
                                            &host_id,
                                            &remote_sid,
                                            cx,
                                        );
                                    });
                                })
                                .child(
                                    svg()
                                        .data(CLOSE_SVG)
                                        .size(aera_ui::icon_px(12.))
                                        .flex_shrink_0()
                                        .text_color(if is_kill_armed {
                                            theme.danger
                                        } else {
                                            theme.muted
                                        }),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id(("delete-saved-session", ix))
                            .w(px(20.))
                            .h(px(20.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .tooltip(move |_, cx| {
                                HeaderTooltip::new(
                                    if is_delete_armed {
                                        "Click again to delete"
                                    } else {
                                        "Delete Session"
                                    },
                                    cx,
                                )
                            })
                            .when(!is_delete_armed && !suppress_hover, |b| {
                                b.opacity(0.0)
                                    .group_hover("saved-row", |s| s.opacity(1.0))
                                    .hover(move |s| s.bg(hover_strong))
                            })
                            .when(!is_delete_armed && suppress_hover, |b| b.opacity(0.0))
                            .when(is_delete_armed, |b| {
                                b.opacity(1.0)
                                    .bg(danger_bg)
                                    .hover(move |s| s.bg(danger_hover_bg))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                panel_delete.update(cx, |this, cx| {
                                    this.handle_delete_saved_session_click(&id_for_delete, cx);
                                });
                            })
                            .child(
                                svg()
                                    .data(TRASH_SVG)
                                    .size(aera_ui::icon_px(12.))
                                    .flex_shrink_0()
                                    .text_color(if is_delete_armed {
                                        theme.danger
                                    } else {
                                        theme.muted
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_saved_sessions(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let query = if self.sessions_search_open {
            self.sessions_search.read(cx).value().trim().to_lowercase()
        } else {
            String::new()
        };
        let snippet_matches = (!query.is_empty())
            .then(|| self.cached_session_snippets(&query, cx))
            .flatten();
        let store_ref = self.store.read(cx);
        let theme = store_ref.theme().clone();
        let hover_bg = theme.hover;
        let all_saved = store_ref.saved_sessions();
        let total_saved = all_saved.len();
        let show_all = store_ref.show_all_projects_sessions();
        let project_cwds = store_ref.project_cwds();

        let mut running_by_pid: HashMap<String, RunningRowInfo> =
            HashMap::with_capacity(store_ref.sessions().len() * 2);
        for s in store_ref.sessions() {
            let avatar = s.chat.read(cx).avatars.agent_avatar.clone();
            let streaming = s.is_streaming(cx) || s.has_running_subagents(cx);
            let connecting = s.connecting_tick(cx).is_some();
            let info = RunningRowInfo {
                id: s.id,
                avatar,
                streaming,
                connecting,
            };
            if let Some(pid) = s.persistent_id.as_deref() {
                running_by_pid.insert(pid.to_string(), info.clone());
            }
            let model_sid = s.chat.read(cx).model.session_id.0.as_ref();
            if !model_sid.is_empty() {
                running_by_pid.entry(model_sid.to_string()).or_insert(info);
            }
        }

        let remote_live_by_pid: HashMap<String, RemoteActiveSessionInfo> = store_ref
            .remote_active_sessions()
            .filter(|info| !running_by_pid.contains_key(info.session_id.as_str()))
            .map(|info| (info.session_id.clone(), info.clone()))
            .collect();

        let saved_ids: HashSet<&str> = all_saved.iter().map(|s| s.id.as_str()).collect();
        let extra_live_remote: Vec<&RemoteActiveSessionInfo> = store_ref
            .detached_remote_active_sessions(cx)
            .into_iter()
            .filter(|info| {
                if saved_ids.contains(info.session_id.as_str()) {
                    return false;
                }
                if show_all || project_cwds.is_empty() {
                    return true;
                }
                let saved_meta = store_ref.saved_session_meta(&info.session_id);
                project_cwds.iter().any(|cwd| {
                    cwd == &info.storage_key || saved_meta.is_some_and(|m| &m.cwd == cwd)
                })
            })
            .collect();
        let extra_live_count = extra_live_remote.len();

        let worktree_by_path: HashMap<PathBuf, String> = store_ref
            .worktrees()
            .iter()
            .filter(|w| !w.is_main)
            .map(|w| (w.path.clone(), w.branch.clone()))
            .collect();

        let mut entries: Vec<SavedListEntry> = Vec::with_capacity(extra_live_count + total_saved);

        for info in extra_live_remote {
            let short_id: String = info.session_id.chars().take(8).collect();
            let saved_meta = store_ref.saved_session_meta(&info.session_id);
            let (agent_name, _) = store_ref.resolve_remote_agent_label(info);
            let title = store_ref
                .custom_title_for(&info.session_id)
                .map(str::to_string)
                .or_else(|| {
                    saved_meta.and_then(|m| crate::model::clean_saved_session_title(&m.title))
                })
                .unwrap_or_else(|| format!("{agent_name} · {short_id}"));
            let host_label = if info.host_label.is_empty() {
                info.host_id.as_str()
            } else {
                info.host_label.as_str()
            };
            if !query.is_empty() {
                let meta_match = Self::contains_icase(&title, &query)
                    || Self::contains_icase(&agent_name, &query)
                    || Self::contains_icase(host_label, &query)
                    || Self::contains_icase(&info.remote_cwd, &query)
                    || Self::contains_icase(&info.session_id, &query);
                if !meta_match {
                    continue;
                }
            }
            entries.push(SavedListEntry::LiveRemote(info.clone()));
        }

        for (index, item) in all_saved.iter().enumerate() {
            let display_title = crate::model::clean_saved_session_title(&item.title);
            let snippet = if query.is_empty() {
                None
            } else {
                let meta_match = display_title
                    .as_deref()
                    .is_some_and(|t| Self::contains_icase(t, &query))
                    || Self::contains_icase(&item.agent_name, &query)
                    || Self::contains_icase(&item.profile, &query)
                    || Self::contains_icase(&item.id, &query);
                let snip = snippet_matches
                    .as_ref()
                    .and_then(|map| map.get(&item.id).cloned());
                if !meta_match && snip.is_none() {
                    continue;
                }
                snip
            };
            entries.push(SavedListEntry::Saved {
                index,
                id: item.id.clone(),
                snippet,
            });
        }

        let entry_count = entries.len();
        let filter_changed = {
            let mut prev = self.saved_list_filter.borrow_mut();
            if prev.0 != query || prev.1 != show_all {
                prev.0.clone_from(&query);
                prev.1 = show_all;
                true
            } else {
                false
            }
        };
        if filter_changed || entry_count != self.saved_list_state.item_count() {
            self.saved_list_state.reset(entry_count);
        }
        self.saved_list_state.step_smooth_scroll_for_frame(window);

        let total_badge_count = total_saved + extra_live_count;
        let list_body: AnyElement = if entry_count == 0 {
            let msg = if total_badge_count == 0 {
                "No saved sessions yet"
            } else {
                "No matching sessions"
            };
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .px(px(16.))
                .pb(px(16.))
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .max_w(aera_ui::rem_px(460.))
                        .px(px(10.))
                        .py(px(12.))
                        .text_size(aera_ui::rem_px(12.))
                        .text_color(theme.dim)
                        .child(msg),
                )
                .into_any_element()
        } else {
            let entries = Rc::new(entries);
            let running_by_pid = Rc::new(running_by_pid);
            let remote_live_by_pid = Rc::new(remote_live_by_pid);
            let worktree_by_path = Rc::new(worktree_by_path);
            let panel_entity = cx.entity().clone();
            let store_entity = self.store.clone();
            let list_state = self.saved_list_state.clone();
            let list_state_for_bar = self.saved_list_state.clone();
            let list_state_for_scroll = self.saved_list_state.clone();
            let theme_for_rows = theme.clone();
            let scrollbar_color = theme.scrollbar;

            div()
                .relative()
                .w_full()
                .flex_1()
                .min_h_0()
                .child(div().id("saved-sessions-list").size_full().min_h_0().child(
                    crate::chat_list::chat_list_with_metrics(
                        self.saved_list_state.clone(),
                        move |metrics, _window, cx| {
                            let ix = metrics.index;
                            let Some(entry) = entries.get(ix) else {
                                return div().into_any_element();
                            };
                            let suppress_hover = list_state.is_hover_suppressed_on_scroll();
                            let armed_action = panel_entity.read(cx).armed_session_action.clone();
                            let store_ref = store_entity.read(cx);
                            let is_last = ix + 1 == entry_count;
                            let row = match entry {
                                SavedListEntry::LiveRemote(info) => {
                                    Self::render_live_remote_session_row(
                                        ix,
                                        info,
                                        &panel_entity,
                                        store_ref,
                                        armed_action.as_ref(),
                                        show_all,
                                        suppress_hover,
                                        &theme_for_rows,
                                    )
                                }
                                SavedListEntry::Saved { index, id, snippet } => {
                                    let all_saved = store_ref.saved_sessions();
                                    let Some(item) = all_saved
                                        .get(*index)
                                        .filter(|s| &s.id == id)
                                        .or_else(|| all_saved.iter().find(|s| &s.id == id))
                                    else {
                                        return div().into_any_element();
                                    };
                                    Self::render_saved_session_row(
                                        ix,
                                        item,
                                        snippet.clone(),
                                        &panel_entity,
                                        store_ref,
                                        &running_by_pid,
                                        &remote_live_by_pid,
                                        &worktree_by_path,
                                        armed_action.as_ref(),
                                        show_all,
                                        suppress_hover,
                                        &theme_for_rows,
                                    )
                                }
                            };
                            div()
                                .w_full()
                                .px(px(16.))
                                .pb(if is_last { px(16.) } else { px(4.) })
                                .flex()
                                .flex_col()
                                .items_center()
                                .child(div().w_full().max_w(aera_ui::rem_px(460.)).child(row))
                                .into_any_element()
                        },
                    ),
                ))
                .child(
                    aera_ui::OverlayScrollbar::custom(
                        "saved-sessions-scrollbar",
                        scrollbar_color,
                        move || {
                            let max_y = list_state_for_bar.max_offset_for_scrollbar().y.max(px(0.));
                            let raw_y = -list_state_for_bar.scroll_px_offset_for_scrollbar().y;
                            let cur_y = if f32::from(raw_y).is_finite() {
                                raw_y.clamp(px(0.), max_y)
                            } else {
                                px(0.)
                            };
                            (f32::from(max_y), f32::from(cur_y))
                        },
                    )
                    .on_scroll(move |next_y, _window, _cx| {
                        let max_y = list_state_for_scroll
                            .max_offset_for_scrollbar()
                            .y
                            .max(px(0.));
                        let target_y = if next_y >= f32::from(max_y) - 0.5 {
                            px(-1_000_000.)
                        } else {
                            px(-next_y)
                        };
                        list_state_for_scroll
                            .set_offset_from_scrollbar(Point::new(px(0.), target_y));
                    }),
                )
                .into_any_element()
        };

        div()
            .w_full()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.clear_armed_session_action(cx)),
            )
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(16.))
                    .pt(px(16.))
                    .pb(px(10.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(aera_ui::rem_px(460.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.fg)
                                            .child("Sessions"),
                                    )
                                    .when(total_badge_count > 0, |d| {
                                        d.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded_full()
                                                .bg(theme.control)
                                                .text_size(aera_ui::rem_px(11.))
                                                .text_color(theme.muted)
                                                .child(total_badge_count.to_string()),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .id("toggle-saved-sessions-scope")
                                            .h(px(22.))
                                            .px(px(7.))
                                            .rounded(px(6.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor(CursorStyle::PointingHand)
                                            .when(show_all, |d| d.bg(theme.control))
                                            .hover(move |s| s.bg(hover_bg))
                                            .text_size(aera_ui::rem_px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if show_all {
                                                theme.accent
                                            } else {
                                                theme.dim
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.armed_session_action = None;
                                                this.store.update(cx, |store, cx| {
                                                    store.toggle_all_projects_sessions(cx);
                                                });
                                            }))
                                            .child(if show_all {
                                                "All projects"
                                            } else {
                                                "This project"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("toggle-saved-sessions-search")
                                            .w(px(22.))
                                            .h(px(22.))
                                            .rounded(px(6.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor(CursorStyle::PointingHand)
                                            .when(self.sessions_search_open, |d| d.bg(hover_bg))
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_sessions_search(window, cx);
                                            }))
                                            .child(
                                                svg()
                                                    .data(SEARCH_ICON_SVG)
                                                    .size(aera_ui::icon_px(12.))
                                                    .flex_shrink_0()
                                                    .text_color(if self.sessions_search_open {
                                                        theme.accent
                                                    } else {
                                                        theme.muted
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("refresh-saved-sessions")
                                            .w(px(22.))
                                            .h(px(22.))
                                            .rounded(px(6.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.armed_session_action = None;
                                                this.store.update(cx, |store, cx| {
                                                    store.reload_saved_sessions(cx);
                                                    store.request_remote_sessions_refresh(cx);
                                                });
                                            }))
                                            .child(
                                                svg()
                                                    .data(REFRESH_ICON_SVG)
                                                    .size(aera_ui::icon_px(12.))
                                                    .flex_shrink_0()
                                                    .text_color(theme.muted),
                                            ),
                                    ),
                            ),
                    ),
            )
            .when(self.sessions_search_open, |d| {
                d.child(
                    div()
                        .w_full()
                        .flex_shrink_0()
                        .px(px(16.))
                        .pb(px(10.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(
                            div()
                                .w_full()
                                .max_w(aera_ui::rem_px(460.))
                                .px(px(10.))
                                .child(
                                    div()
                                        .w_full()
                                        .px(px(9.))
                                        .py(px(5.))
                                        .rounded(px(7.))
                                        .bg(theme.surface)
                                        .border_1()
                                        .border_color(theme.border)
                                        .capture_key_down(cx.listener(
                                            |this, ev: &KeyDownEvent, _, cx| {
                                                if ev.keystroke.key == "escape" {
                                                    this.close_sessions_search(cx);
                                                    cx.stop_propagation();
                                                }
                                            },
                                        ))
                                        .child(self.sessions_search.clone()),
                                ),
                        ),
                )
            })
            .child(list_body)
    }
}
