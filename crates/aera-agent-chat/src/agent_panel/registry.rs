use gpui::{
    Context, CursorStyle, Focusable as _, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Window, div, img,
    prelude::*, px, svg,
};

use crate::theme_vesper as v;

use super::AgentPanel;

impl AgentPanel {
    pub fn open_registry(&mut self, cx: &mut Context<Self>) {
        self.empty_tab = super::EmptyTab::Registry;
        let is_empty = self.store.read(cx).registry_agents().is_empty();
        if is_empty {
            self.store
                .update(cx, |store, cx| store.refresh_registry(false, cx));
        }
        cx.notify();
    }

    pub fn close_registry(&mut self, cx: &mut Context<Self>) {
        self.empty_tab = super::EmptyTab::Agents;
        self.registry_search_open = false;
        self.registry_search
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    pub fn toggle_registry_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.registry_search_open = !self.registry_search_open;
        if self.registry_search_open {
            let focus = self.registry_search.focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.registry_search
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    pub fn close_registry_search(&mut self, cx: &mut Context<Self>) {
        if !self.registry_search_open {
            return;
        }
        self.registry_search_open = false;
        self.registry_search
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    pub(super) fn render_registry(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let is_loading = store.registry_loading;
        let error_msg = store.registry_error.clone();
        let installing_id = store.installing_agent_id.clone();
        let install_progress = store.install_progress;
        let query = if self.registry_search_open {
            self.registry_search
                .read(cx)
                .value()
                .trim()
                .to_ascii_lowercase()
        } else {
            String::new()
        };

        let total_count = store.registry_agents().len();
        let installed_ids: Vec<String> = store
            .installed_agents()
            .iter()
            .map(|a| a.id.clone())
            .collect();
        let installed_count = installed_ids.len();
        let installed_map = store.installed_agents().to_vec();
        let installed_only = self.registry_installed_only;
        let mut filtered: Vec<_> = store
            .registry_agents()
            .iter()
            .filter(|entry| {
                if installed_only && !installed_ids.contains(&entry.id) {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                entry.name.to_ascii_lowercase().contains(&query)
                    || entry.id.to_ascii_lowercase().contains(&query)
                    || entry.description.to_ascii_lowercase().contains(&query)
                    || entry
                        .authors
                        .as_ref()
                        .is_some_and(|a| a.iter().any(|s| s.to_ascii_lowercase().contains(&query)))
            })
            .cloned()
            .collect();
        filtered.sort_by_key(|entry| {
            let has_update = store.has_update_available(entry);
            let is_inst = installed_ids.contains(&entry.id);
            if has_update {
                0u8
            } else if is_inst {
                1u8
            } else {
                2u8
            }
        });
        let count_label = SharedString::from(format!("{installed_count}/{total_count}"));
        let search_open = self.registry_search_open;

        div()
            .relative()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(v::c(v::BG))
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(14.))
                    .pt(px(6.))
                    .pb(px(4.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(v::c(v::FG))
                                    .child("Agents"),
                            )
                            .child(
                                div()
                                    .id("registry-installed-filter")
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(if installed_only {
                                        v::c(v::PEACH).opacity(0.14)
                                    } else {
                                        v::c(v::CONTROL)
                                    })
                                    .hover(|s| s.bg(v::c(v::HOVER)))
                                    .cursor(CursorStyle::PointingHand)
                                    .text_size(px(11.))
                                    .text_color(if installed_only {
                                        v::c(v::PEACH)
                                    } else {
                                        v::c(v::MUTED)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.registry_installed_only =
                                            !this.registry_installed_only;
                                        cx.notify();
                                    }))
                                    .child(count_label),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .id("registry-search-toggle")
                                    .w(px(26.))
                                    .h(px(26.))
                                    .rounded(px(7.))
                                    .bg(if search_open {
                                        v::c(0x2B2016)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(|s| {
                                        s.bg(if search_open {
                                            v::c(0x36281C)
                                        } else {
                                            v::c(v::HOVER)
                                        })
                                    })
                                    .cursor(CursorStyle::PointingHand)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_registry_search(window, cx);
                                    }))
                                    .child(
                                        img(if search_open {
                                            self.search_icon_active.clone()
                                        } else {
                                            self.search_icon.clone()
                                        })
                                        .w(px(14.))
                                        .h(px(14.)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("registry-refresh-btn")
                                    .w(px(26.))
                                    .h(px(26.))
                                    .rounded(px(7.))
                                    .hover(|s| s.bg(v::c(v::HOVER)))
                                    .cursor(if is_loading {
                                        CursorStyle::Arrow
                                    } else {
                                        CursorStyle::PointingHand
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !is_loading {
                                            this.store.update(cx, |store, cx| {
                                                store.refresh_registry(true, cx);
                                            });
                                        }
                                    }))
                                    .child(
                                        img(self.refresh_icon.clone())
                                            .w(px(14.))
                                            .h(px(14.))
                                            .opacity(if is_loading { 0.4 } else { 1.0 }),
                                    ),
                            ),
                    ),
            )
            .when(search_open, |d| {
                d.child(
                    div()
                        .w_full()
                        .px(px(14.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(v::c(v::BORDER))
                        .child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .bg(v::c(v::SURFACE))
                                .border_1()
                                .border_color(v::c(v::BORDER))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                    if ev.keystroke.key == "escape" {
                                        this.close_registry_search(cx);
                                        cx.stop_propagation();
                                    }
                                }))
                                .child(img(self.search_icon.clone()).w(px(13.)).h(px(13.)))
                                .child(div().flex_1().min_w_0().child(self.registry_search.clone())),
                        ),
                )
            })
            .when_some(error_msg, |d, err| {
                d.child(
                    div()
                        .w_full()
                        .px(px(14.))
                        .py(px(8.))
                        .bg(v::c(0x2B1618))
                        .border_b_1()
                        .border_color(v::c(0x5A2327))
                        .text_size(px(11.5))
                        .text_color(v::c(0xF38BA8))
                        .child(SharedString::from(err)),
                )
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("acp-registry-scroll")
                            .w_full()
                            .h_full()
                            .min_h_0()
                            .track_scroll(&self.registry_scroll.handle)
                            .on_scroll(cx.listener(|this, _, _, cx| {
                                this.flash_registry_scrollbar(cx);
                            }))
                            .overflow_y_scroll()
                            .px(px(14.))
                            .pt(px(6.))
                            .pb(px(14.))
                            .flex()
                    .flex_col()
                    .gap(px(8.))
                    .when(filtered.is_empty() && !is_loading, |d| {
                        d.child(
                            div()
                                .w_full()
                                .py(px(28.))
                                .text_center()
                                .text_size(px(12.))
                                .text_color(v::c(v::MUTED))
                                .child("No ACP agents found."),
                        )
                    })
                    .children(filtered.into_iter().enumerate().map(|(ix, entry)| {
                        let is_installed = installed_ids.contains(&entry.id);
                        let is_installing = installing_id.as_deref() == Some(entry.id.as_str());
                        let has_update = store.has_update_available(&entry);
                        let is_updating = store.is_agent_updating(&entry.id);
                        let icon_path = store.registry_icon_path(&entry.id);
                        let monogram = SharedString::from(
                            entry
                                .name
                                .chars()
                                .next()
                                .map(|c| c.to_uppercase().to_string())
                                .unwrap_or_else(|| "?".to_string()),
                        );
                        let is_supported = entry.is_supported_on_current_platform();
                        let dist_label = entry.distribution_label();
                        let name = SharedString::from(entry.name.clone());
                        let version = SharedString::from(format!("v{}", entry.version));
                        let provider = SharedString::from(entry.provider_name());
                        let desc = SharedString::from(entry.description.clone());
                        let repo_url = entry
                            .repository
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let site_url = entry
                            .website
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .filter(|s| repo_url.as_deref() != Some(*s))
                            .map(str::to_string);
                        let entry_for_install = entry.clone();
                        let installed_match =
                            installed_map.iter().find(|a| a.id == entry.id).cloned();
                        let entry_id_remove = entry.id.clone();

                        div()
                            .id(("registry-agent-row", ix))
                            .w_full()
                            .p(px(12.))
                            .rounded(px(10.))
                            .bg(v::c(v::SURFACE))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .w(px(30.))
                                            .h(px(30.))
                                            .rounded(px(8.))
                                            .bg(v::c(v::CONTROL))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .map(|d| {
                                                if let Some(path) = icon_path {
                                                    d.child(
                                                        svg()
                                                            .external_path(path)
                                                            .w(px(16.))
                                                            .h(px(16.))
                                                            .text_color(v::c(v::MUTED)),
                                                    )
                                                } else {
                                                    d.text_size(px(12.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(v::c(v::MUTED))
                                                        .child(monogram)
                                                }
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(v::c(v::FG))
                                            .truncate()
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .px(px(5.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(v::c(v::CONTROL))
                                            .text_size(px(10.5))
                                            .text_color(v::c(v::MUTED))
                                            .flex_shrink_0()
                                            .child(version),
                                    )
                                    .child(
                                        div()
                                            .px(px(5.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(v::c(v::CONTROL))
                                            .text_size(px(10.5))
                                            .text_color(v::c(v::DIM))
                                            .flex_shrink_0()
                                            .child(dist_label),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .flex_wrap()
                                            .gap(px(8.))
                                            .text_size(px(11.))
                                            .text_color(v::c(v::DIM))
                                            .child(provider)
                                            .when_some(repo_url, |d, url| {
                                                let label = if url.contains("github.com") {
                                                    "GitHub ↗"
                                                } else {
                                                    "Repo ↗"
                                                };
                                                d.child(
                                                    div()
                                                        .id(("reg-repo-link", ix))
                                                        .cursor(CursorStyle::PointingHand)
                                                        .hover(|s| s.text_color(v::c(v::FG)))
                                                        .on_click(move |_, _, cx| {
                                                            cx.open_url(&url);
                                                        })
                                                        .child(label),
                                                )
                                            })
                                            .when_some(site_url, |d, url| {
                                                d.child(
                                                    div()
                                                        .id(("reg-site-link", ix))
                                                        .cursor(CursorStyle::PointingHand)
                                                        .hover(|s| s.text_color(v::c(v::FG)))
                                                        .on_click(move |_, _, cx| {
                                                            cx.open_url(&url);
                                                        })
                                                        .child("Website ↗"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .when(is_installed && !is_installing, |d| {
                                                let entry_for_update = entry_for_install.clone();
                                                d.when(is_updating, |d| {
                                                    d.child(
                                                        div()
                                                            .px(px(7.))
                                                            .py(px(4.))
                                                            .rounded(px(6.))
                                                            .bg(v::c(v::CONTROL))
                                                            .text_color(v::c(v::PEACH))
                                                            .text_size(px(11.))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .child("Updating…"),
                                                    )
                                                })
                                                .when(!is_updating && has_update && is_supported, |d| {
                                                    d.child(
                                                        div()
                                                            .id(("reg-update", ix))
                                                            .px(px(8.))
                                                            .py(px(4.))
                                                            .rounded(px(6.))
                                                            .bg(v::c(v::CONTROL))
                                                            .hover(|s| s.bg(v::c(v::HOVER)))
                                                            .text_color(v::c(v::PEACH))
                                                            .text_size(px(11.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .cursor(CursorStyle::PointingHand)
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    let entry_c =
                                                                        entry_for_update.clone();
                                                                    this.store.update(
                                                                        cx,
                                                                        |store, cx| {
                                                                            store
                                                                                .install_from_registry(
                                                                                    entry_c, cx,
                                                                                );
                                                                        },
                                                                    );
                                                                },
                                                            ))
                                                            .child("Update"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .id(("reg-launch", ix))
                                                        .px(px(9.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::PEACH))
                                                        .text_color(v::c(v::BG))
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                if let Some(inst) = &installed_match
                                                                {
                                                                    this.launch_acp_agent(
                                                                        inst, window, cx,
                                                                    );
                                                                }
                                                            },
                                                        ))
                                                        .child("Launch"),
                                                )
                                                .child(
                                                    div()
                                                        .id(("reg-remove", ix))
                                                        .px(px(7.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::CONTROL))
                                                        .hover(|s| s.bg(v::c(v::HOVER)))
                                                        .text_color(v::c(v::MUTED))
                                                        .text_size(px(11.5))
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.store.update(cx, |store, cx| {
                                                                    store.remove_agent(
                                                                        &entry_id_remove,
                                                                        cx,
                                                                    );
                                                                });
                                                            },
                                                        ))
                                                        .child("Remove"),
                                                )
                                            })
                                            .when(!is_installed && is_supported && !is_installing, |d| {
                                                d.child(
                                                    div()
                                                        .id(("reg-install", ix))
                                                        .px(px(9.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::CONTROL))
                                                        .hover(|s| s.bg(v::c(v::HOVER)))
                                                        .text_color(v::c(v::FG))
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                let entry_c =
                                                                    entry_for_install.clone();
                                                                this.store.update(
                                                                    cx,
                                                                    |store, cx| {
                                                                        store
                                                                            .install_from_registry(
                                                                                entry_c, cx,
                                                                            );
                                                                    },
                                                                );
                                                            },
                                                        ))
                                                        .child("Install"),
                                                )
                                            })
                                            .when(is_installing, |d| {
                                                let pct = SharedString::from(format!(
                                                    "{:.0}%",
                                                    (install_progress * 100.0).clamp(0.0, 100.0)
                                                ));
                                                d.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(v::c(v::PEACH))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(pct),
                                                )
                                                .child(
                                                    div()
                                                        .id(("reg-cancel-install", ix))
                                                        .px(px(8.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::CONTROL))
                                                        .hover(|s| s.bg(v::c(v::HOVER)))
                                                        .text_color(v::c(v::MUTED))
                                                        .text_size(px(11.5))
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(
                                                            |this, _, _, cx| {
                                                                this.store.update(cx, |store, cx| {
                                                                    store.cancel_install(cx);
                                                                });
                                                            },
                                                        ))
                                                        .child("Cancel"),
                                                )
                                            })
                                            .when(!is_installed && !is_supported, |d| {
                                                d.child(
                                                    div()
                                                        .px(px(8.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::CONTROL))
                                                        .text_color(v::c(v::DIM))
                                                        .text_size(px(11.))
                                                        .child("Unsupported"),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(v::c(v::MUTED))
                                    .child(desc),
                            )
                            .when(is_installing, |d| {
                                let fill_frac = install_progress.clamp(0.02, 1.0);
                                d.child(
                                    div()
                                        .w_full()
                                        .h(px(3.))
                                        .mt(px(2.))
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(v::c(v::CONTROL))
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(fill_frac))
                                                .rounded_full()
                                                .bg(v::c(v::PEACH)),
                                        ),
                                )
                            })
                    })),
                    )
                    .when(self.registry_scroll.visible, |el| {
                        el.child(super::render_scrollbar_overlay(
                            self.registry_scroll.handle.clone(),
                        ))
                    }),
            )
    }
}
