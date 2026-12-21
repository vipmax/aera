use gpui::{img, pulsating_between};

use crate::aura::{AURA_BREATHE_DURATION_MS, synced_pulse_element};

use super::{
    AcpAuthState, AnyElement, ChatView, ClipboardItem, Context, Duration, FluentBuilder,
    FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, svg,
};

const LOCK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="7" width="9" height="6.5" rx="1.5"/><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"/></svg>"#;
const PERSON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><circle cx="8" cy="6.2" r="1.9"/><path d="M4.7 12.4a3.9 3.9 0 0 1 6.6 0"/></svg>"#;
const KEY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><circle cx="5.5" cy="9.5" r="2.75"/><path d="M7.6 7.4L13 2"/><path d="M10.5 4.5l2 2"/><path d="M12 3l1.5 1.5"/></svg>"#;
const BUILDING_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M3 13.5V3.5a1 1 0 0 1 1-1h5a1 1 0 0 1 1 1v10"/><path d="M10 6.5h2a1 1 0 0 1 1 1v6"/><path d="M2 13.5h12"/><path d="M5.5 5.25h1.5M5.5 8h1.5M5.5 10.75h1.5"/></svg>"#;
const ARROW_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8h9"/><path d="M8.75 4.25L12.5 8l-3.75 3.75"/></svg>"#;
const EXTERNAL_LINK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M7 3.5H4a1.5 1.5 0 0 0-1.5 1.5v7A1.5 1.5 0 0 0 4 13.5h7a1.5 1.5 0 0 0 1.5-1.5V9"/><path d="M9.5 2.5h4v4"/><path d="M13.5 2.5L7.5 8.5"/></svg>"#;
const ALERT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><path d="M8 5v3.5"/><circle cx="8" cy="11.2" r="0.6" fill="currentColor"/></svg>"#;

fn auth_method_svg(method_id: &str) -> &'static [u8] {
    let lower = method_id.to_ascii_lowercase();
    if lower.contains("oauth-business")
        || lower.contains("enterprise")
        || lower.contains("platform")
    {
        BUILDING_SVG
    } else if lower.contains("oauth") || lower.contains("google") {
        PERSON_SVG
    } else if lower.contains("key") {
        KEY_SVG
    } else {
        LOCK_SVG
    }
}

impl ChatView {
    pub(crate) fn render_auth_empty_state(
        &self,
        auth: &AcpAuthState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let accent_hover = t.accent_hover;
        let fg = t.fg;
        let title_agent = auth
            .agent_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.avatars.agent_label.as_str());

        let body = if auth.is_authenticating {
            let dot = synced_pulse_element(
                "acp-auth-waiting-pulse",
                div().w(px(7.)).h(px(7.)).rounded_full().bg(t.accent),
                Duration::from_millis(AURA_BREATHE_DURATION_MS),
                |el, delta| {
                    let p = pulsating_between(0.0, 1.0)(delta);
                    el.opacity(0.4 + 0.6 * p)
                },
            );

            let url_actions = auth.auth_url.as_ref().map(|url| {
                let open_url = url.clone();
                let copy_url = url.clone();
                div()
                    .w_full()
                    .pt(px(4.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("acp-auth-open-browser")
                            .debug_selector(|| "acp-auth-open-browser".to_string())
                            .px(px(14.))
                            .py(px(7.))
                            .rounded(px(8.))
                            .bg(t.accent)
                            .hover(move |s| s.bg(accent_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent_fg)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.open_url(&open_url);
                            }))
                            .child(
                                svg()
                                    .data(EXTERNAL_LINK_SVG)
                                    .size(aera_ui::icon_px(13.))
                                    .flex_shrink_0()
                                    .text_color(t.accent_fg),
                            )
                            .child("Open Sign-In Page in Browser"),
                    )
                    .child(
                        div()
                            .id("acp-auth-copy-url")
                            .debug_selector(|| "acp-auth-copy-url".to_string())
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .bg(t.control)
                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                            .cursor_pointer()
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(t.muted)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()));
                                this.show_toast("Copied sign-in link", cx);
                            }))
                            .child("Copy Sign-In Link"),
                    )
            });

            div()
                .w_full()
                .p(px(16.))
                .rounded(px(12.))
                .bg(t.surface)
                .border_1()
                .border_color(t.border)
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.))
                .child(
                    div().flex().items_center().gap(px(8.)).child(dot).child(
                        div()
                            .text_size(aera_ui::rem_px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.fg)
                            .child("Waiting for authentication…"),
                    ),
                )
                .child(
                    div()
                        .text_size(aera_ui::rem_px(12.))
                        .text_color(t.muted)
                        .text_center()
                        .child("Please complete sign-in in your browser window."),
                )
                .when_some(url_actions, gpui::ParentElement::child)
                .child(
                    div()
                        .id("acp-auth-cancel")
                        .debug_selector(|| "acp-auth-cancel".to_string())
                        .mt(px(2.))
                        .px(px(12.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                        .text_size(aera_ui::rem_px(12.))
                        .text_color(t.muted)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_authentication(cx);
                        }))
                        .child("Cancel"),
                )
                .into_any_element()
        } else {
            let show_retry = self.acp.cmd_tx.is_none() || auth.error.is_some();
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .children(auth.methods.iter().enumerate().map(|(ix, method)| {
                    let is_primary = ix == 0;
                    let method_id = method.id.clone();
                    let method_name = SharedString::from(method.name.clone());
                    let method_desc = method
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| SharedString::from(s.to_string()));
                    let icon_bg = if is_primary {
                        t.accent
                    } else {
                        t.accent_tint_bg
                    };
                    let icon_fg = if is_primary { t.accent_fg } else { t.accent };
                    let border_col = if is_primary {
                        t.accent_tint_border
                    } else {
                        t.border
                    };

                    div()
                        .id(SharedString::from(format!("acp-auth-method-{ix}")))
                        .debug_selector(move || format!("acp-auth-method-{ix}"))
                        .w_full()
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .bg(t.surface)
                        .border_1()
                        .border_color(border_col)
                        .hover(move |s| s.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.authenticate(method_id.clone(), cx);
                        }))
                        .child(
                            div()
                                .w(px(28.))
                                .h(px(28.))
                                .flex_shrink_0()
                                .rounded(px(7.))
                                .bg(icon_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .data(auth_method_svg(&method.id))
                                        .size(aera_ui::icon_px(14.))
                                        .flex_shrink_0()
                                        .text_color(icon_fg),
                                ),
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
                                        .text_size(aera_ui::rem_px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.fg)
                                        .truncate()
                                        .child(method_name),
                                )
                                .when_some(method_desc, |d, desc| {
                                    d.child(
                                        div()
                                            .text_size(aera_ui::rem_px(11.5))
                                            .text_color(t.muted)
                                            .truncate()
                                            .child(desc),
                                    )
                                }),
                        )
                        .child(
                            svg()
                                .data(ARROW_RIGHT_SVG)
                                .size(aera_ui::icon_px(12.))
                                .flex_shrink_0()
                                .text_color(t.dim),
                        )
                }))
                .when(show_retry && self.acp.launch_config.is_some(), |d| {
                    d.child(
                        div()
                            .id("acp-auth-retry")
                            .debug_selector(|| "acp-auth-retry".to_string())
                            .mt(px(4.))
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(t.muted)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.retry_connection(cx);
                            }))
                            .child("Retry Connection"),
                    )
                })
                .into_any_element()
        };

        div()
            .id("acp-auth-empty-state")
            .debug_selector(|| "acp-auth-empty-state".to_string())
            .size_full()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(24.))
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .max_w(px(380.))
                    .my_auto()
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .relative()
                            .w(px(46.))
                            .h(px(46.))
                            .child(match &self.avatars.agent_avatar {
                                Some(img_src) => img(img_src.clone())
                                    .w(px(44.))
                                    .h(px(44.))
                                    .rounded_full()
                                    .into_any_element(),
                                None => crate::avatar_settings::render_default_agent_avatar(44., t),
                            })
                            .child(
                                div()
                                    .absolute()
                                    .right_0()
                                    .bottom_0()
                                    .w(px(18.))
                                    .h(px(18.))
                                    .rounded_full()
                                    .bg(t.accent)
                                    .border_1()
                                    .border_color(t.bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .data(LOCK_SVG)
                                            .size(aera_ui::icon_px(10.))
                                            .flex_shrink_0()
                                            .text_color(t.accent_fg),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(17.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.fg)
                                    .text_center()
                                    .child(format!("Authenticate to {title_agent}")),
                            )
                            .child(
                                div()
                                    .max_w(px(340.))
                                    .text_size(aera_ui::rem_px(12.5))
                                    .line_height(aera_ui::rem_px(17.5))
                                    .text_color(t.muted)
                                    .text_center()
                                    .child("Choose an account or sign-in method to start using this agent profile."),
                            ),
                    )
                    .when_some(auth.error.as_ref(), |d, err| {
                        d.child(
                            div()
                                .id("acp-auth-error")
                                .debug_selector(|| "acp-auth-error".to_string())
                                .w_full()
                                .px(px(12.))
                                .py(px(8.))
                                .rounded(px(8.))
                                .bg(t.danger_bg)
                                .border_1()
                                .border_color(t.danger_border)
                                .flex()
                                .items_start()
                                .gap(px(8.))
                                .text_size(aera_ui::rem_px(11.5))
                                .line_height(aera_ui::rem_px(16.))
                                .text_color(t.danger)
                                .child(
                                    svg()
                                        .data(ALERT_SVG)
                                        .mt(px(2.))
                                        .size(aera_ui::icon_px(13.))
                                        .flex_shrink_0()
                                        .text_color(t.danger),
                                )
                                .child(div().flex_1().min_w_0().child(err.clone())),
                        )
                    })
                    .child(body),
            )
            .into_any_element()
    }

    pub(crate) fn render_auth_top_banner(
        &self,
        auth: &AcpAuthState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let accent_hover = t.accent_hover;
        let fg = t.fg;

        let subtitle = if let Some(err) = &auth.error {
            div()
                .text_size(aera_ui::rem_px(11.))
                .text_color(t.danger)
                .truncate()
                .child(err.clone())
        } else {
            div()
                .text_size(aera_ui::rem_px(11.))
                .text_color(t.muted)
                .truncate()
                .child("Sign in to continue using this agent.")
        };

        let actions = if auth.is_authenticating {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .flex_shrink_0()
                .when_some(auth.auth_url.as_ref(), |d, url| {
                    let open_url = url.clone();
                    d.child(
                        div()
                            .id("acp-auth-banner-open")
                            .debug_selector(|| "acp-auth-banner-open".to_string())
                            .px(px(9.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .bg(t.accent)
                            .hover(move |s| s.bg(accent_hover))
                            .cursor_pointer()
                            .text_size(aera_ui::rem_px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent_fg)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.open_url(&open_url);
                            }))
                            .child("Open Browser"),
                    )
                })
                .child(
                    div()
                        .id("acp-auth-banner-cancel")
                        .debug_selector(|| "acp-auth-banner-cancel".to_string())
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(t.control)
                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                        .cursor_pointer()
                        .text_size(aera_ui::rem_px(11.5))
                        .text_color(t.muted)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_authentication(cx);
                        }))
                        .child("Cancel"),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .flex_wrap()
                .children(auth.methods.iter().enumerate().map(|(ix, method)| {
                    let is_primary = ix == 0;
                    let method_id = method.id.clone();
                    let label = SharedString::from(method.name.clone());
                    let bg = if is_primary { t.accent } else { t.control };
                    let text_col = if is_primary { t.accent_fg } else { t.fg };
                    div()
                        .id(SharedString::from(format!("acp-auth-banner-method-{ix}")))
                        .debug_selector(move || format!("acp-auth-banner-method-{ix}"))
                        .px(px(9.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(bg)
                        .hover(move |s| {
                            if is_primary {
                                s.bg(accent_hover)
                            } else {
                                s.bg(hover_bg)
                            }
                        })
                        .cursor_pointer()
                        .text_size(aera_ui::rem_px(11.5))
                        .font_weight(if is_primary {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(text_col)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.authenticate(method_id.clone(), cx);
                        }))
                        .child(label)
                }))
                .into_any_element()
        };

        div()
            .id("acp-auth-top-banner")
            .debug_selector(|| "acp-auth-top-banner".to_string())
            .w_full()
            .px(px(14.))
            .py(px(9.))
            .bg(t.surface)
            .border_b_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        svg()
                            .data(LOCK_SVG)
                            .size(aera_ui::icon_px(14.))
                            .flex_shrink_0()
                            .text_color(t.accent),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.fg)
                                    .child(if auth.is_authenticating {
                                        "Authenticating…"
                                    } else {
                                        "Authentication required"
                                    }),
                            )
                            .child(subtitle),
                    ),
            )
            .child(actions)
            .into_any_element()
    }

    pub(crate) fn render_disconnected_top_banner(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let accent_hover = t.accent_hover;
        let subtitle: SharedString = self.acp.disconnect_error.as_deref().map_or_else(
            || SharedString::new_static("Connection lost. Reconnect or send a message to retry."),
            |err| SharedString::from(err.to_string()),
        );

        div()
            .id("acp-disconnected-top-banner")
            .debug_selector(|| "acp-disconnected-top-banner".to_string())
            .w_full()
            .px(px(14.))
            .py(px(9.))
            .bg(t.surface)
            .border_b_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        svg()
                            .data(ALERT_SVG)
                            .size(aera_ui::icon_px(14.))
                            .flex_shrink_0()
                            .text_color(t.danger),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.fg)
                                    .child("Agent disconnected"),
                            )
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.))
                                    .text_color(t.muted)
                                    .truncate()
                                    .child(subtitle),
                            ),
                    ),
            )
            .child(
                div()
                    .id("acp-reconnect-btn")
                    .debug_selector(|| "acp-reconnect-btn".to_string())
                    .flex_shrink_0()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(t.accent)
                    .hover(move |s| s.bg(accent_hover))
                    .cursor_pointer()
                    .text_size(aera_ui::rem_px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.accent_fg)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.retry_connection(cx);
                    }))
                    .child("Reconnect"),
            )
            .into_any_element()
    }
}
