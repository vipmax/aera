use std::collections::{HashMap, HashSet};

use gpui::{
    Context, CursorStyle, Focusable as _, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Window, div, prelude::*,
    px, svg,
};

use crate::acp_registry::{ACPRegistryAgentEntry, InstalledAgent};

use super::{ALERT_SVG, AgentPanel, CLOSE_SVG, REFRESH_ICON_SVG, SEARCH_ICON_SVG};

pub(super) struct RegistryEntryRow<'a> {
    pub(super) entry: &'a ACPRegistryAgentEntry,
    pub(super) rank: u8,
    pub(super) is_installed: bool,
    pub(super) has_update: bool,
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

fn registry_entry_matches_query(entry: &ACPRegistryAgentEntry, query_lower: &str) -> bool {
    contains_icase(&entry.name, query_lower)
        || contains_icase(&entry.id, query_lower)
        || contains_icase(&entry.description, query_lower)
        || entry.authors.as_ref().is_some_and(|authors| {
            authors
                .iter()
                .any(|author| contains_icase(author, query_lower))
        })
}

pub(super) fn filter_and_sort_registry_entries<'a>(
    registry_agents: &'a [ACPRegistryAgentEntry],
    installed_agents: &[InstalledAgent],
    installed_only: bool,
    query_lower: &str,
) -> Vec<RegistryEntryRow<'a>> {
    let mut installed_ids: HashSet<&str> = HashSet::with_capacity(installed_agents.len());
    let mut installed_versions_by_root: HashMap<String, &str> =
        HashMap::with_capacity(installed_agents.len());
    for agent in installed_agents {
        installed_ids.insert(agent.id.as_str());
        installed_versions_by_root
            .entry(agent.root_agent_id())
            .or_insert(agent.version.as_str());
    }

    let mut filtered = Vec::with_capacity(registry_agents.len());
    for entry in registry_agents {
        let is_installed = installed_ids.contains(entry.id.as_str());
        if installed_only && !is_installed {
            continue;
        }
        if !query_lower.is_empty() && !registry_entry_matches_query(entry, query_lower) {
            continue;
        }
        let has_update = installed_versions_by_root
            .get(entry.id.as_str())
            .is_some_and(|installed_ver| *installed_ver != entry.version.as_str());
        let rank = if has_update {
            0u8
        } else if is_installed {
            1u8
        } else {
            2u8
        };
        filtered.push(RegistryEntryRow {
            entry,
            rank,
            is_installed,
            has_update,
        });
    }
    filtered.sort_by_key(|row| row.rank);
    filtered
}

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
        let theme = store.theme().clone();
        let hover_bg = theme.hover;
        let accent_tint_hover = theme.accent_tint_hover_bg;
        let fg_color = theme.fg;
        let scrollbar_color = theme.scrollbar;
        let is_loading = store.registry_loading;
        let error_msg = store.registry_error.clone();
        let install_error = store.registry_install_error.clone();
        let installing_id = store.installing_agent_id.clone();
        let install_progress = store.install_progress;
        let query = if self.registry_search_open {
            let raw = self.registry_search.read(cx).value();
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                trimmed.to_lowercase()
            }
        } else {
            String::new()
        };

        let total_count = store.registry_agents().len();
        let installed_count = store.installed_agents().len();
        let installed_only = self.registry_installed_only;
        let filtered = filter_and_sort_registry_entries(
            store.registry_agents(),
            store.installed_agents(),
            installed_only,
            &query,
        );
        let count_label = SharedString::from(format!("{installed_count}/{total_count}"));
        let search_open = self.registry_search_open;

        div()
            .relative()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.bg)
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
                                    .text_size(aera_ui::rem_px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child("Agents"),
                            )
                            .child(
                                div()
                                    .id("registry-installed-filter")
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(if installed_only {
                                        theme.accent.opacity(0.14)
                                    } else {
                                        theme.control
                                    })
                                    .hover(move |s| s.bg(hover_bg))
                                    .cursor(CursorStyle::PointingHand)
                                    .text_size(aera_ui::rem_px(11.))
                                    .text_color(if installed_only {
                                        theme.accent
                                    } else {
                                        theme.muted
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
                                        theme.accent_tint_bg
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(move |s| {
                                        s.bg(if search_open {
                                            accent_tint_hover
                                        } else {
                                            hover_bg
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
                                        svg()
                                            .data(SEARCH_ICON_SVG)
                                            .size(aera_ui::icon_px(14.))
                                            .flex_shrink_0()
                                            .text_color(if search_open {
                                                theme.accent
                                            } else {
                                                theme.muted
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("registry-refresh-btn")
                                    .w(px(26.))
                                    .h(px(26.))
                                    .rounded(px(7.))
                                    .hover(move |s| s.bg(hover_bg))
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
                                        svg()
                                            .data(REFRESH_ICON_SVG)
                                            .size(aera_ui::icon_px(14.))
                                            .flex_shrink_0()
                                            .text_color(theme.muted)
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
                        .border_color(theme.border)
                        .child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border)
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                    if ev.keystroke.key == "escape" {
                                        this.close_registry_search(cx);
                                        cx.stop_propagation();
                                    }
                                }))
                                .child(
                                    svg()
                                        .data(SEARCH_ICON_SVG)
                                        .size(aera_ui::icon_px(13.))
                                        .flex_shrink_0()
                                        .text_color(theme.muted),
                                )
                                .child(div().flex_1().min_w_0().child(self.registry_search.clone())),
                        ),
                )
            })
            .when_some(error_msg, |d, err| {
                d.child(
                    div()
                        .id("registry-error-banner")
                        .debug_selector(|| "registry-error-banner".to_string())
                        .w_full()
                        .px(px(14.))
                        .py(px(9.))
                        .bg(theme.danger_bg)
                        .border_b_1()
                        .border_color(theme.danger_border)
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            svg()
                                .data(ALERT_SVG)
                                .size(aera_ui::icon_px(14.))
                                .mt(px(1.))
                                .flex_shrink_0()
                                .text_color(theme.danger),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(aera_ui::rem_px(11.5))
                                .text_color(theme.danger)
                                .child(SharedString::from(err)),
                        )
                        .child(
                            div()
                                .id("registry-error-dismiss")
                                .debug_selector(|| "registry-error-dismiss".to_string())
                                .w(px(20.))
                                .h(px(20.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| {
                                        store.clear_registry_error(cx);
                                    });
                                }))
                                .child(
                                    svg()
                                        .data(CLOSE_SVG)
                                        .size(aera_ui::icon_px(11.))
                                        .text_color(theme.danger),
                                ),
                        ),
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
                            .track_scroll(&self.registry_scroll)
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
                                        .text_size(aera_ui::rem_px(12.))
                                        .text_color(theme.muted)
                                        .child("No ACP agents found."),
                                )
                            })
                            .children(filtered.into_iter().enumerate().map(|(ix, row)| {
                                let entry = row.entry;
                                let is_installed = row.is_installed;
                                let has_update = row.has_update;
                                let is_installing =
                                    installing_id.as_deref() == Some(entry.id.as_str());
                                let is_updating = store.is_agent_updating(&entry.id);
                                let icon_path = store.registry_icon_path(&entry.id);
                                let row_install_error = install_error
                                    .as_ref()
                                    .filter(|(failed_id, _)| failed_id == &entry.id)
                                    .map(|(_, msg)| msg.clone());
                                let is_supported = entry.is_supported_on_current_platform();
                                let dist_label = entry.distribution_label();
                                let name = SharedString::from(entry.name.clone());
                                let version = SharedString::from(format!("v{}", entry.version));
                                let provider = SharedString::from(entry.provider_name());
                                let desc = SharedString::from(entry.description.clone());
                                let repo_trimmed = entry
                                    .repository
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty());
                                let site_url = entry
                                    .website
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty() && repo_trimmed != Some(*s))
                                    .map(str::to_string);
                                let repo_url = repo_trimmed.map(str::to_string);

                                div()
                                    .id(("registry-agent-row", ix))
                                    .w_full()
                                    .p(px(12.))
                                    .rounded(px(10.))
                                    .bg(theme.surface)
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
                                                    .bg(theme.control)
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .map(|d| {
                                                        if let Some(path) = icon_path {
                                                            d.child(
                                                                svg()
                                                                    .external_path(path)
                                                                    .size(aera_ui::icon_px(16.))
                                                                    .text_color(theme.muted),
                                                            )
                                                        } else {
                                                            let monogram = SharedString::from(
                                                                entry.name.chars().next().map_or_else(
                                                                    || "?".to_string(),
                                                                    |c| c.to_uppercase().to_string(),
                                                                ),
                                                            );
                                                            d.text_size(aera_ui::rem_px(12.5))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(theme.muted)
                                                                .child(monogram)
                                                        }
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(aera_ui::rem_px(13.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.fg)
                                                    .truncate()
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(theme.control)
                                                    .text_size(aera_ui::rem_px(10.5))
                                                    .text_color(theme.muted)
                                                    .flex_shrink_0()
                                                    .child(version),
                                            )
                                            .child(
                                                div()
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(theme.control)
                                                    .text_size(aera_ui::rem_px(10.5))
                                                    .text_color(theme.dim)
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
                                                    .text_size(aera_ui::rem_px(11.))
                                                    .text_color(theme.dim)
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
                                                                .hover(move |s| {
                                                                    s.text_color(fg_color)
                                                                })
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
                                                                .hover(move |s| {
                                                                    s.text_color(fg_color)
                                                                })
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
                                                        let agent_id =
                                                            SharedString::from(entry.id.clone());
                                                        let agent_id_launch = agent_id.clone();
                                                        let agent_id_remove = agent_id.clone();
                                                        d.when(is_updating, |d| {
                                                            d.child(
                                                                div()
                                                                    .px(px(7.))
                                                                    .py(px(4.))
                                                                    .rounded(px(6.))
                                                                    .bg(theme.control)
                                                                    .text_color(theme.accent)
                                                                    .text_size(aera_ui::rem_px(11.))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .child("Updating…"),
                                                            )
                                                        })
                                                        .when(
                                                            !is_updating
                                                                && has_update
                                                                && is_supported,
                                                            |d| {
                                                                let agent_id_update =
                                                                    agent_id.clone();
                                                                d.child(
                                                                    div()
                                                                        .id(("reg-update", ix))
                                                                        .px(px(8.))
                                                                        .py(px(4.))
                                                                        .rounded(px(6.))
                                                                        .bg(theme.control)
                                                                        .hover(move |s| {
                                                                            s.bg(hover_bg)
                                                                        })
                                                                        .text_color(theme.accent)
                                                                        .text_size(aera_ui::rem_px(11.5))
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .cursor(
                                                                            CursorStyle::PointingHand,
                                                                        )
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                this.store.update(
                                                                                    cx,
                                                                                    |store, cx| {
                                                                                        if let Some(entry_c) = store
                                                                                            .registry_agents()
                                                                                            .iter()
                                                                                            .find(|e| e.id == agent_id_update.as_ref())
                                                                                            .cloned()
                                                                                        {
                                                                                            store.install_from_registry(
                                                                                                entry_c, cx,
                                                                                            );
                                                                                        }
                                                                                    },
                                                                                );
                                                                            },
                                                                        ))
                                                                        .child("Update"),
                                                                )
                                                            },
                                                        )
                                                        .child(
                                                            div()
                                                                .id(("reg-launch", ix))
                                                                .px(px(9.))
                                                                .py(px(4.))
                                                                .rounded(px(6.))
                                                                .bg(theme.accent)
                                                                .text_color(theme.accent_fg)
                                                                .text_size(aera_ui::rem_px(11.5))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .cursor(CursorStyle::PointingHand)
                                                                .on_click(cx.listener(
                                                                    move |this, _, window, cx| {
                                                                        let installed = this
                                                                            .store
                                                                            .read(cx)
                                                                            .installed_agents()
                                                                            .iter()
                                                                            .find(|a| a.id == agent_id_launch.as_ref())
                                                                            .cloned();
                                                                        if let Some(inst) = installed
                                                                        {
                                                                            this.launch_acp_agent(
                                                                                &inst, window, cx,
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
                                                                .bg(theme.control)
                                                                .hover(move |s| s.bg(hover_bg))
                                                                .text_color(theme.muted)
                                                                .text_size(aera_ui::rem_px(11.5))
                                                                .cursor(CursorStyle::PointingHand)
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.store.update(
                                                                            cx,
                                                                            |store, cx| {
                                                                                store.remove_agent(
                                                                                    agent_id_remove.as_ref(),
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        );
                                                                    },
                                                                ))
                                                                .child("Remove"),
                                                        )
                                                    })
                                                    .when(
                                                        !is_installed
                                                            && is_supported
                                                            && !is_installing,
                                                        |d| {
                                                            let agent_id_install =
                                                                entry.id.clone();
                                                            d.child(
                                                                div()
                                                                    .id(("reg-install", ix))
                                                                    .px(px(9.))
                                                                    .py(px(4.))
                                                                    .rounded(px(6.))
                                                                    .bg(theme.control)
                                                                    .hover(move |s| s.bg(hover_bg))
                                                                    .text_color(theme.fg)
                                                                    .text_size(aera_ui::rem_px(11.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .cursor(
                                                                        CursorStyle::PointingHand,
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            this.store.update(
                                                                                cx,
                                                                                |store, cx| {
                                                                                    if let Some(entry_c) = store
                                                                                        .registry_agents()
                                                                                        .iter()
                                                                                        .find(|e| e.id == agent_id_install)
                                                                                        .cloned()
                                                                                    {
                                                                                        store.install_from_registry(
                                                                                            entry_c, cx,
                                                                                        );
                                                                                    }
                                                                                },
                                                                            );
                                                                        },
                                                                    ))
                                                                    .child("Install"),
                                                            )
                                                        },
                                                    )
                                                    .when(is_installing, |d| {
                                                        let pct = SharedString::from(format!(
                                                            "{:.0}%",
                                                            (install_progress * 100.0)
                                                                .clamp(0.0, 100.0)
                                                        ));
                                                        d.child(
                                                            div()
                                                                .text_size(aera_ui::rem_px(11.))
                                                                .text_color(theme.accent)
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .child(pct),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(("reg-cancel-install", ix))
                                                                .px(px(8.))
                                                                .py(px(4.))
                                                                .rounded(px(6.))
                                                                .bg(theme.control)
                                                                .hover(move |s| s.bg(hover_bg))
                                                                .text_color(theme.muted)
                                                                .text_size(aera_ui::rem_px(11.5))
                                                                .cursor(CursorStyle::PointingHand)
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.store.update(
                                                                            cx,
                                                                            |store, cx| {
                                                                                store
                                                                                    .cancel_install(
                                                                                        cx,
                                                                                    );
                                                                            },
                                                                        );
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
                                                                .bg(theme.control)
                                                                .text_color(theme.dim)
                                                                .text_size(aera_ui::rem_px(11.))
                                                                .child("Unsupported"),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(11.5))
                                            .text_color(theme.muted)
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
                                                .bg(theme.control)
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(gpui::relative(fill_frac))
                                                        .rounded_full()
                                                        .bg(theme.accent),
                                                ),
                                        )
                                    })
                                    .when_some(row_install_error, |d, err| {
                                        d.child(
                                            div()
                                                .debug_selector(|| {
                                                    "registry-agent-install-error".to_string()
                                                })
                                                .w_full()
                                                .mt(px(2.))
                                                .px(px(8.))
                                                .py(px(6.))
                                                .rounded(px(6.))
                                                .bg(theme.danger_bg)
                                                .border_1()
                                                .border_color(theme.danger_border)
                                                .flex()
                                                .items_start()
                                                .gap(px(6.))
                                                .child(
                                                    svg()
                                                        .data(ALERT_SVG)
                                                        .size(aera_ui::icon_px(12.))
                                                        .mt(px(1.))
                                                        .flex_shrink_0()
                                                        .text_color(theme.danger),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .text_size(aera_ui::rem_px(11.))
                                                        .text_color(theme.danger)
                                                        .child(SharedString::from(err)),
                                                ),
                                        )
                                    })
                            })),
                    )
                    .child(aera_ui::OverlayScrollbar::scroll(
                        "acp-registry-scrollbar",
                        self.registry_scroll.clone(),
                        scrollbar_color,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(
        id: &str,
        name: &str,
        version: &str,
        desc: &str,
        authors: &[&str],
    ) -> ACPRegistryAgentEntry {
        ACPRegistryAgentEntry {
            id: id.to_string(),
            name: name.to_string(),
            version: version.to_string(),
            description: desc.to_string(),
            authors: (!authors.is_empty())
                .then(|| authors.iter().map(|s| (*s).to_string()).collect()),
            ..Default::default()
        }
    }

    fn make_installed(id: &str, version: &str, profile: Option<&str>) -> InstalledAgent {
        InstalledAgent {
            id: id.to_string(),
            name: id.to_string(),
            version: version.to_string(),
            profile: profile.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn filter_and_sort_registry_orders_updates_installed_then_available() {
        let registry = vec![
            make_entry("fresh", "Fresh Agent", "1.0.0", "Brand new", &["Acme"]),
            make_entry("cur", "Current Agent", "2.0.0", "Up to date", &["Beta"]),
            make_entry(
                "outdated",
                "Outdated Agent",
                "3.0.0",
                "Needs bump",
                &["Gamma"],
            ),
            make_entry("prof-only", "Profile Root", "1.2.0", "Profile update", &[]),
        ];
        let installed = vec![
            make_installed("cur", "2.0.0", None),
            make_installed("outdated", "2.5.0", None),
            make_installed("prof-only-work", "1.0.0", Some("Work")),
        ];

        let rows = filter_and_sort_registry_entries(&registry, &installed, false, "");
        let ids: Vec<(&str, u8, bool, bool)> = rows
            .iter()
            .map(|r| (r.entry.id.as_str(), r.rank, r.is_installed, r.has_update))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("outdated", 0, true, true),
                ("prof-only", 0, false, true),
                ("cur", 1, true, false),
                ("fresh", 2, false, false),
            ]
        );
    }

    #[test]
    fn filter_and_sort_registry_matches_icase_across_fields_and_installed_only() {
        let registry = vec![
            make_entry("codex", "Codex CLI", "1.0.0", "OpenAI agent", &["OpenAI"]),
            make_entry(
                "claude",
                "Claude Code",
                "1.0.0",
                "Anthropic coding",
                &["Anthropic"],
            ),
            make_entry("ru", "Агент", "1.0.0", "Русское описание", &["Команда"]),
        ];
        let installed = vec![make_installed("claude", "1.0.0", None)];

        assert_eq!(
            filter_and_sort_registry_entries(&registry, &installed, true, "")
                .into_iter()
                .map(|r| r.entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["claude"]
        );
        assert_eq!(
            filter_and_sort_registry_entries(&registry, &installed, false, "anthropic")
                .into_iter()
                .map(|r| r.entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["claude"]
        );
        assert_eq!(
            filter_and_sort_registry_entries(&registry, &installed, false, "openai")
                .into_iter()
                .map(|r| r.entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["codex"]
        );
        assert_eq!(
            filter_and_sort_registry_entries(&registry, &installed, false, "описание")
                .into_iter()
                .map(|r| r.entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["ru"]
        );
    }
}
