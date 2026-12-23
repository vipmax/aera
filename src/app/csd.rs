//! Linux client-side window decorations (shadow, border, resize hitboxes, and caption buttons).

use gpui::{
    AnyElement, Bounds, BoxShadow, Corners, CursorStyle, Decorations, HitboxBehavior, Hsla,
    InteractiveElement as _, IntoElement, MAX_BUTTONS_PER_SIDE, MouseButton, ParentElement as _,
    Pixels, Point, ResizeEdge, Rgba, Size, StatefulInteractiveElement as _, Styled, Tiling, Window,
    WindowButton, WindowButtonLayout, canvas, div, point, prelude::FluentBuilder as _, px, size,
    transparent_black,
};

use crate::icons::{Icon, render_icon_fixed};
use crate::theme::Theme;

pub(super) const CSD_SHADOW_PX: f32 = 12.0;
const CSD_ROUNDING_PX: f32 = 10.0;
const CSD_BORDER_PX: f32 = 1.0;

pub(super) const DEFAULT_LINUX_BUTTON_LAYOUT: WindowButtonLayout = WindowButtonLayout {
    left: [None; MAX_BUTTONS_PER_SIDE],
    right: [
        Some(WindowButton::Minimize),
        Some(WindowButton::Maximize),
        Some(WindowButton::Close),
    ],
};

/// Horizontal shadow insets `(left, right)` added around the root view when client-side
/// decorations are active on untiled edges.
pub(super) const fn horizontal_insets(decorations: Decorations) -> (f32, f32) {
    match decorations {
        Decorations::Server => (0.0, 0.0),
        Decorations::Client { tiling } => (
            if tiling.left { 0.0 } else { CSD_SHADOW_PX },
            if tiling.right { 0.0 } else { CSD_SHADOW_PX },
        ),
    }
}

fn corner_radii(tiling: Tiling) -> Corners<Pixels> {
    let radius = |rounded: bool| {
        if rounded {
            px(CSD_ROUNDING_PX)
        } else {
            px(0.0)
        }
    };
    Corners {
        top_left: radius(!tiling.top && !tiling.left),
        top_right: radius(!tiling.top && !tiling.right),
        bottom_left: radius(!tiling.bottom && !tiling.left),
        bottom_right: radius(!tiling.bottom && !tiling.right),
    }
}

fn with_corner_radii<E: Styled>(element: E, radii: Corners<Pixels>) -> E {
    element
        .rounded_tl(radii.top_left)
        .rounded_tr(radii.top_right)
        .rounded_bl(radii.bottom_left)
        .rounded_br(radii.bottom_right)
}

/// Wraps the root application view with client-side window decorations (shadow, border,
/// rounded corners, and edge-resize hitboxes) whenever the window uses `Decorations::Client`.
///
/// When `Decorations::Server` is active (always on macOS/Windows, and on Linux WMs with
/// server-side decorations), returns `content` unchanged.
pub(super) fn wrap_window_decorations(
    content: impl IntoElement,
    border_color: Rgba,
    window: &mut Window,
) -> AnyElement {
    let decorations = window.window_decorations();
    let Decorations::Client { tiling } = decorations else {
        window.set_client_inset(px(0.0));
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        window.set_client_corner_radii(Corners::default());
        return content.into_any_element();
    };

    let shadow = px(CSD_SHADOW_PX);
    let border = px(CSD_BORDER_PX);
    let radii = corner_radii(tiling);
    let is_resizable = window.is_resizable();

    window.set_client_inset(shadow);
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    window.set_client_corner_radii(radii);

    let frame = with_corner_radii(div(), radii)
        .overflow_hidden()
        .cursor(CursorStyle::Arrow)
        .border_color(border_color)
        .when(!tiling.top, |el| el.border_t(border))
        .when(!tiling.bottom, |el| el.border_b(border))
        .when(!tiling.left, |el| el.border_l(border))
        .when(!tiling.right, |el| el.border_r(border))
        .when(!tiling.is_tiled(), |el| {
            el.shadow(vec![
                BoxShadow::new(
                    px(0.0),
                    px(0.0),
                    Hsla {
                        h: 0.0,
                        s: 0.0,
                        l: 0.0,
                        a: 0.4,
                    },
                )
                .blur_radius(shadow / 2.0),
            ])
        })
        .on_mouse_move(|_, _, cx| cx.stop_propagation())
        .size_full()
        .child(content);

    with_corner_radii(div().id("aera-csd-backdrop"), radii)
        .relative()
        .bg(transparent_black())
        .size_full()
        .when(!tiling.top, |el| el.pt(shadow))
        .when(!tiling.bottom, |el| el.pb(shadow))
        .when(!tiling.left, |el| el.pl(shadow))
        .when(!tiling.right, |el| el.pr(shadow))
        .when(is_resizable, |el| {
            el.on_mouse_down(MouseButton::Left, move |event, window, _| {
                let win_size = window.window_bounds().get_bounds().size;
                if let Some(edge) = resize_edge(event.position, shadow, win_size, tiling) {
                    window.start_window_resize(edge);
                }
            })
        })
        .child(frame)
        .when(is_resizable, |el| {
            el.child(
                canvas(
                    move |_bounds, window, _| {
                        let win_size = window.window_bounds().get_bounds().size;
                        resize_edge_regions(win_size, shadow, tiling)
                            .map(|(bounds, edge)| {
                                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                                (hitbox, resize_edge_cursor(edge))
                            })
                            .collect::<Vec<_>>()
                    },
                    |_bounds, hitboxes, window, _| {
                        for (hitbox, cursor) in hitboxes {
                            window.set_cursor_style(cursor, &hitbox);
                        }
                    },
                )
                .size_full()
                .absolute(),
            )
        })
        .into_any_element()
}

/// Renders one side (left or right) of Linux CSD window control buttons following the desktop
/// environment's `WindowButtonLayout` and `WindowControls` capabilities.
pub(super) fn render_linux_window_controls(
    id: &'static str,
    buttons: [Option<WindowButton>; MAX_BUTTONS_PER_SIDE],
    theme: &Theme,
    window: &Window,
) -> Option<AnyElement> {
    let supported = window.window_controls();
    let is_maximized = window.is_maximized();
    let is_minimizable = window.is_minimizable();
    let is_resizable = window.is_resizable();

    let elements: Vec<AnyElement> = buttons
        .into_iter()
        .flatten()
        .filter(|button| match button {
            WindowButton::Minimize => supported.minimize,
            WindowButton::Maximize => supported.maximize,
            WindowButton::Close => true,
        })
        .map(|button| {
            render_linux_window_button(button, is_maximized, is_minimizable, is_resizable, theme)
        })
        .collect();

    if elements.is_empty() {
        return None;
    }

    Some(
        div()
            .id(id)
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(elements)
            .into_any_element(),
    )
}

fn render_linux_window_button(
    button: WindowButton,
    is_maximized: bool,
    is_minimizable: bool,
    is_resizable: bool,
    theme: &Theme,
) -> AnyElement {
    let enabled = match button {
        WindowButton::Minimize => is_minimizable,
        WindowButton::Maximize => is_resizable,
        WindowButton::Close => true,
    };
    let icon = match button {
        WindowButton::Minimize => Icon::WindowMinimize,
        WindowButton::Maximize if is_maximized => Icon::WindowRestore,
        WindowButton::Maximize => Icon::WindowMaximize,
        WindowButton::Close => Icon::WindowClose,
    };
    let is_close = matches!(button, WindowButton::Close);
    let icon_color = if enabled {
        theme.foreground.alpha(0.85)
    } else {
        theme.gutter_foreground.alpha(0.45)
    };
    let hover_bg = if is_close {
        gpui::rgb(0x00E8_1123).alpha(0.85)
    } else {
        theme.button_hover_bg()
    };
    let active_bg = if is_close {
        gpui::rgb(0x00E8_1123).alpha(0.7)
    } else {
        theme.button_bg()
    };

    div()
        .id(button.id())
        .w(px(24.0))
        .h(px(24.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |el| {
            el.cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(active_bg))
        })
        .on_mouse_move(|_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if !enabled {
                return;
            }
            match button {
                WindowButton::Minimize => window.minimize_window(),
                WindowButton::Maximize => window.zoom_window(),
                WindowButton::Close => window.remove_window(),
            }
        })
        .child(render_icon_fixed(icon, 14.0, icon_color))
        .into_any_element()
}

fn resize_edge(
    pos: Point<Pixels>,
    shadow_size: Pixels,
    window_size: Size<Pixels>,
    tiling: Tiling,
) -> Option<ResizeEdge> {
    resize_edge_regions(window_size, shadow_size, tiling)
        .rfind(|(bounds, _)| bounds.contains(&pos))
        .map(|(_, edge)| edge)
}

const fn resize_edge_cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// Regions are yielded in hitbox registration order: corners come after sides so
/// they win over edges on overlap.
fn resize_edge_regions(
    window_size: Size<Pixels>,
    shadow_size: Pixels,
    tiling: Tiling,
) -> impl DoubleEndedIterator<Item = (Bounds<Pixels>, ResizeEdge)> {
    [
        (ResizeEdge::Top, !tiling.top),
        (ResizeEdge::Bottom, !tiling.bottom),
        (ResizeEdge::Left, !tiling.left),
        (ResizeEdge::Right, !tiling.right),
        (ResizeEdge::TopLeft, !tiling.top && !tiling.left),
        (ResizeEdge::TopRight, !tiling.top && !tiling.right),
        (ResizeEdge::BottomLeft, !tiling.bottom && !tiling.left),
        (ResizeEdge::BottomRight, !tiling.bottom && !tiling.right),
    ]
    .into_iter()
    .filter(|(_, enabled)| *enabled)
    .map(move |(edge, _)| (resize_edge_bounds(edge, window_size, shadow_size), edge))
}

fn resize_edge_bounds(
    edge: ResizeEdge,
    window_size: Size<Pixels>,
    shadow_size: Pixels,
) -> Bounds<Pixels> {
    let corner_size = size(shadow_size * 1.5, shadow_size * 1.5);
    match edge {
        ResizeEdge::Top => Bounds::new(Point::default(), size(window_size.width, shadow_size)),
        ResizeEdge::Bottom => Bounds::new(
            point(px(0.0), window_size.height - shadow_size),
            size(window_size.width, shadow_size),
        ),
        ResizeEdge::Left => Bounds::new(Point::default(), size(shadow_size, window_size.height)),
        ResizeEdge::Right => Bounds::new(
            point(window_size.width - shadow_size, px(0.0)),
            size(shadow_size, window_size.height),
        ),
        ResizeEdge::TopLeft => Bounds::new(Point::default(), corner_size),
        ResizeEdge::TopRight => Bounds::new(
            point(window_size.width - corner_size.width, px(0.0)),
            corner_size,
        ),
        ResizeEdge::BottomLeft => Bounds::new(
            point(px(0.0), window_size.height - corner_size.height),
            corner_size,
        ),
        ResizeEdge::BottomRight => Bounds::new(
            point(
                window_size.width - corner_size.width,
                window_size.height - corner_size.height,
            ),
            corner_size,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_insets_account_for_server_and_tiling() {
        assert_eq!(horizontal_insets(Decorations::Server), (0.0, 0.0));
        assert_eq!(
            horizontal_insets(Decorations::Client {
                tiling: Tiling::default(),
            }),
            (CSD_SHADOW_PX, CSD_SHADOW_PX)
        );
        assert_eq!(
            horizontal_insets(Decorations::Client {
                tiling: Tiling {
                    left: true,
                    ..Tiling::default()
                },
            }),
            (0.0, CSD_SHADOW_PX)
        );
        assert_eq!(
            horizontal_insets(Decorations::Client {
                tiling: Tiling::tiled(),
            }),
            (0.0, 0.0)
        );
    }

    #[test]
    fn corner_radii_flatten_tiled_edges() {
        let floating = corner_radii(Tiling::default());
        assert_eq!(floating.top_left, px(CSD_ROUNDING_PX));
        assert_eq!(floating.bottom_right, px(CSD_ROUNDING_PX));

        let left_tiled = corner_radii(Tiling {
            left: true,
            ..Tiling::default()
        });
        assert_eq!(left_tiled.top_left, px(0.0));
        assert_eq!(left_tiled.bottom_left, px(0.0));
        assert_eq!(left_tiled.top_right, px(CSD_ROUNDING_PX));
        assert_eq!(left_tiled.bottom_right, px(CSD_ROUNDING_PX));

        let fully_tiled = corner_radii(Tiling::tiled());
        assert_eq!(fully_tiled, Corners::default());
    }

    #[test]
    fn resize_edge_resolves_corners_sides_and_tiled_edges() {
        let win = size(px(800.0), px(600.0));
        let shadow = px(CSD_SHADOW_PX);
        let floating = Tiling::default();

        assert_eq!(
            resize_edge(point(px(2.0), px(2.0)), shadow, win, floating),
            Some(ResizeEdge::TopLeft)
        );
        assert_eq!(
            resize_edge(point(px(798.0), px(2.0)), shadow, win, floating),
            Some(ResizeEdge::TopRight)
        );
        assert_eq!(
            resize_edge(point(px(2.0), px(598.0)), shadow, win, floating),
            Some(ResizeEdge::BottomLeft)
        );
        assert_eq!(
            resize_edge(point(px(798.0), px(598.0)), shadow, win, floating),
            Some(ResizeEdge::BottomRight)
        );
        assert_eq!(
            resize_edge(point(px(400.0), px(4.0)), shadow, win, floating),
            Some(ResizeEdge::Top)
        );
        assert_eq!(
            resize_edge(point(px(400.0), px(596.0)), shadow, win, floating),
            Some(ResizeEdge::Bottom)
        );
        assert_eq!(
            resize_edge(point(px(4.0), px(300.0)), shadow, win, floating),
            Some(ResizeEdge::Left)
        );
        assert_eq!(
            resize_edge(point(px(796.0), px(300.0)), shadow, win, floating),
            Some(ResizeEdge::Right)
        );
        assert_eq!(
            resize_edge(point(px(400.0), px(300.0)), shadow, win, floating),
            None
        );

        let tiled_top_left = Tiling {
            top: true,
            left: true,
            ..Tiling::default()
        };
        assert_eq!(
            resize_edge(point(px(2.0), px(2.0)), shadow, win, tiled_top_left),
            None
        );
        assert_eq!(
            resize_edge(point(px(798.0), px(598.0)), shadow, win, tiled_top_left),
            Some(ResizeEdge::BottomRight)
        );
    }
}
