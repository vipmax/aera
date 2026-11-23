use gpui::{
    Context, CursorStyle, Focusable as _, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Window, div, img, prelude::*, px,
};

use crate::theme_vesper as v;

use super::AgentPanel;

impl AgentPanel {
    pub fn open_registry(&mut self, cx: &mut Context<Self>) {
        self.show_registry = true;
        let is_empty = self.store.read(cx).registry_agents().is_empty();
        if is_empty {
            self.store
                .update(cx, |store, cx| store.refresh_registry(false, cx));
        }
        cx.notify();
    }

    pub fn close_registry(&mut self, cx: &mut Context<Self>) {
        self.show_registry = false;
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
        let filtered: Vec<_> = store
            .registry_agents()
            .iter()
            .filter(|entry| {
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

        let installed_ids: Vec<String> = store
            .installed_agents()
            .iter()
            .map(|a| a.id.clone())
            .collect();
        let installed_count = installed_ids.len();
        let installed_map = store.installed_agents().to_vec();
        let count_label = SharedString::from(format!("{installed_count}/{total_count}"));
        let search_open = self.registry_search_open;

        div()
            .relative()
            .size_full()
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
                    .py(px(10.))
                    .border_b_1()
                    .border_color(v::c(v::BORDER))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("registry-back-btn")
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .hover(|s| s.bg(v::c(v::HOVER)))
                            .cursor(CursorStyle::PointingHand)
                            .text_size(px(12.))
                            .text_color(v::c(v::MUTED))
                            .on_click(cx.listener(|this, _, _, cx| this.close_registry(cx)))
                            .child("‹ Back"),
                    )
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
                                    .child("ACP Registry"),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(v::c(v::CONTROL))
                                    .text_size(px(11.))
                                    .text_color(v::c(v::MUTED))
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
                    .id("acp-registry-scroll")
                    .track_scroll(&self.registry_scroll.handle)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(14.))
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
                        let is_supported = entry.is_supported_on_current_platform();
                        let dist_label = entry.distribution_label();
                        let name = SharedString::from(entry.name.clone());
                        let version = SharedString::from(format!("v{}", entry.version));
                        let provider = SharedString::from(entry.provider_name());
                        let desc = SharedString::from(entry.description.clone());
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
                            .border_1()
                            .border_color(v::c(v::BORDER))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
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
                                                    .child(dist_label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .when(is_installed, |d| {
                                                d.child(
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
                                                        .bg(v::c(v::PEACH))
                                                        .text_color(v::c(v::BG))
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
                                    .text_size(px(11.))
                                    .text_color(v::c(v::DIM))
                                    .child(provider),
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
    }


}
