use super::*;

impl AgentPanel {
    pub(super) fn toggle_sessions_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_search_open = !self.sessions_search_open;
        if self.sessions_search_open {
            let focus = self.sessions_search.focus_handle(cx);
            window.focus(&focus, cx);
        } else {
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

    pub(super) fn cached_session_snippets(
        &self,
        query: &str,
        cx: &App,
    ) -> Rc<HashMap<String, String>> {
        let store_ref = self.store.read(cx);
        let show_all = store_ref.show_all_projects_sessions();
        let all_saved = store_ref.saved_sessions();
        let saved_len = all_saved.len();
        let top_id = all_saved.first().map(|s| s.id.as_str());
        let top_updated = all_saved.first().map_or(0, |s| s.updated_at);

        if let Some(cached) = self.sessions_search_cache.borrow().as_ref()
            && cached.query == query
            && cached.show_all == show_all
            && cached.saved_len == saved_len
            && cached.top_id.as_deref() == top_id
            && cached.top_updated == top_updated
        {
            return Rc::clone(&cached.snippets);
        }

        let snippets = Rc::new(store_ref.search_saved_session_snippets(query));
        *self.sessions_search_cache.borrow_mut() = Some(CachedSessionsSearch {
            query: query.to_string(),
            show_all,
            saved_len,
            top_id: top_id.map(str::to_string),
            top_updated,
            snippets: Rc::clone(&snippets),
        });
        snippets
    }

    pub(super) fn render_saved_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = if self.sessions_search_open {
            self.sessions_search.read(cx).value().trim().to_lowercase()
        } else {
            String::new()
        };
        let snippet_matches = (!query.is_empty()).then(|| self.cached_session_snippets(&query, cx));
        let store_ref = self.store.read(cx);
        let theme = store_ref.theme().clone();
        let hover_bg = theme.hover;
        let hover_strong = theme.hover_strong;
        let danger_bg = theme.danger.opacity(0.18);
        let danger_hover_bg = theme.danger.opacity(0.28);
        let all_saved = store_ref.saved_sessions();
        let total_saved = all_saved.len();
        let show_all = store_ref.show_all_projects_sessions();

        let mut running_by_pid: HashMap<&str, (usize, Option<Arc<Image>>, bool, bool)> =
            HashMap::with_capacity(store_ref.sessions().len());
        for s in store_ref.sessions() {
            if let Some(pid) = s.persistent_id.as_deref() {
                let avatar = s.chat.read(cx).avatars.agent_avatar.clone();
                let streaming = s.is_streaming(cx);
                let connecting = s.connecting_tick(cx).is_some();
                running_by_pid.insert(pid, (s.id, avatar, streaming, connecting));
            }
        }

        let worktree_by_path: HashMap<&std::path::Path, &str> = store_ref
            .worktrees()
            .iter()
            .filter(|w| !w.is_main)
            .map(|w| (w.path.as_path(), w.branch.as_str()))
            .collect();

        let mut list = div()
            .id("saved-sessions-list")
            .w_full()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.saved_scroll)
            .flex()
            .flex_col()
            .gap(px(4.));

        let mut rendered_count = 0usize;
        for (ix, item) in all_saved.iter().enumerate() {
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
            rendered_count += 1;

            let running_info =
                running_by_pid
                    .get(item.id.as_str())
                    .map(|(sid, avatar, streaming, connecting)| {
                        (*sid, avatar.clone(), *streaming, *connecting)
                    });
            let running_session_id = running_info.as_ref().map(|(sid, _, _, _)| *sid);
            let short_id: String = item.id.chars().take(8).collect();
            let mut meta_line = if item.profile.is_empty() || item.profile == "Default" {
                item.agent_name.clone()
            } else {
                format!("{} ({})", item.agent_name, item.profile)
            };
            let mut wt_branch_label: Option<String> = None;
            if !item.cwd.is_empty() {
                let cwd_path = std::path::Path::new(&item.cwd);
                let wt_branch = worktree_by_path.get(cwd_path).copied().or_else(|| {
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
                    meta_line = format!("{meta_line} · {project}");
                }
            }
            let time_line = format!("{short_id} · {}", format_relative_time(item.updated_at));
            let saved_id_for_click = item.id.clone();
            let id_for_delete = item.id.clone();
            let is_close_armed = running_session_id.is_some_and(|sid| {
                self.armed_session_action == Some(ArmedSessionAction::CloseRunning(sid))
            });
            let is_delete_armed = matches!(
                &self.armed_session_action,
                Some(ArmedSessionAction::DeleteSaved(pid)) if pid == &item.id
            );

            list = list.child(
                div()
                    .id(("saved-session-row", ix))
                    .group("saved-row")
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.armed_session_action = None;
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
                    }))
                    .when_some(running_info, |d, (sid, avatar, streaming, connecting)| {
                        d.child(Self::render_avatar_with_status(
                            avatar,
                            sid,
                            "saved-session-aura",
                            36.0,
                            theme.bg,
                            streaming || connecting,
                            &theme,
                        ))
                    })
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
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .truncate()
                                    .child(display_title.unwrap_or_else(|| {
                                        format!("{} · {short_id}", item.agent_name)
                                    })),
                            )
                            .when_some(snippet, |d, snip| {
                                d.child(
                                    div()
                                        .w_full()
                                        .text_size(px(11.))
                                        .text_color(theme.accent)
                                        .truncate()
                                        .child(snip),
                                )
                            })
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .text_size(px(11.))
                                    .text_color(theme.muted)
                                    .child(div().truncate().child(meta_line))
                                    .when_some(wt_branch_label, |d, branch| {
                                        d.child(div().flex_shrink_0().child("·"))
                                            .child(
                                                svg()
                                                    .data(GIT_BRANCH_SVG)
                                                    .size(px(11.))
                                                    .flex_shrink_0()
                                                    .text_color(theme.muted),
                                            )
                                            .child(div().truncate().child(branch))
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(10.5))
                                    .text_color(theme.dim)
                                    .truncate()
                                    .child(time_line),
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
                                        .when(!is_close_armed, |b| {
                                            b.opacity(0.0)
                                                .group_hover("saved-row", |s| s.opacity(1.0))
                                                .hover(move |s| s.bg(hover_strong))
                                        })
                                        .when(is_close_armed, |b| {
                                            b.opacity(1.0)
                                                .bg(danger_bg)
                                                .hover(move |s| s.bg(danger_hover_bg))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.handle_close_running_session_click(running_id, cx);
                                        }))
                                        .child(
                                            svg()
                                                .data(CLOSE_SVG)
                                                .size(px(12.))
                                                .flex_shrink_0()
                                                .text_color(if is_close_armed {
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
                                    .when(!is_delete_armed, |b| {
                                        b.opacity(0.0)
                                            .group_hover("saved-row", |s| s.opacity(1.0))
                                            .hover(move |s| s.bg(hover_strong))
                                    })
                                    .when(is_delete_armed, |b| {
                                        b.opacity(1.0)
                                            .bg(danger_bg)
                                            .hover(move |s| s.bg(danger_hover_bg))
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.handle_delete_saved_session_click(&id_for_delete, cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(TRASH_SVG)
                                            .size(px(12.))
                                            .flex_shrink_0()
                                            .text_color(if is_delete_armed {
                                                theme.danger
                                            } else {
                                                theme.muted
                                            }),
                                    ),
                            ),
                    ),
            );
        }

        if rendered_count == 0 {
            let msg = if total_saved == 0 {
                "No saved sessions yet"
            } else {
                "No matching sessions"
            };
            list = list.child(
                div()
                    .px(px(10.))
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(theme.dim)
                    .child(msg),
            );
        }

        div()
            .w_full()
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.clear_armed_session_action(cx)),
            )
            .child(
                div()
                    .w_full()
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
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child("Sessions"),
                            )
                            .when(total_saved > 0, |d| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(theme.control)
                                        .text_size(px(11.))
                                        .text_color(theme.muted)
                                        .child(total_saved.to_string()),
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
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if show_all { theme.accent } else { theme.dim })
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
                                            .size(px(12.))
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
                                        });
                                    }))
                                    .child(
                                        svg()
                                            .data(REFRESH_ICON_SVG)
                                            .size(px(12.))
                                            .flex_shrink_0()
                                            .text_color(theme.muted),
                                    ),
                            ),
                    ),
            )
            .when(self.sessions_search_open, |d| {
                d.child(
                    div().w_full().px(px(10.)).child(
                        div()
                            .w_full()
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(7.))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                if ev.keystroke.key == "escape" {
                                    this.close_sessions_search(cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(self.sessions_search.clone()),
                    ),
                )
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .child(aera_ui::OverlayScrollbar::scroll(
                        "saved-sessions-scrollbar",
                        self.saved_scroll.clone(),
                        theme.scrollbar,
                    )),
            )
    }
}
