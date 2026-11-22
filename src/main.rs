mod app;
mod empty_panel;
mod icons;
mod panel;
mod theme;

use gpui::{
    App, Bounds, Focusable as _, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*,
    px, size,
};
use gpui_platform::application;

use app::{AeraApp, Quit, bind_keys, set_menus};

fn main() {
    application().run(|cx: &mut App| {
        bind_keys(cx);
        set_menus(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1160.), px(760.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(720.), px(420.))),
            titlebar: Some(TitlebarOptions {
                title: Some("aera".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(14.))),
            }),
            ..Default::default()
        };

        let window = cx
            .open_window(options, |_, cx| cx.new(AeraApp::new))
            .expect("failed to open aera window");

        let _ = window.update(cx, |view, window, cx| {
            window.focus(&view.focus_handle(cx), cx);
        });
        cx.activate(true);
    });
}
