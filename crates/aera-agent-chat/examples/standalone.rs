use gpui::{
    App, Bounds, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions, actions, point,
    prelude::*, px, size,
};
use gpui_platform::application;

use aera_agent_chat::ChatView;

actions!(aera_agent_chat_example, [Quit, CloseWindow]);

fn main() {
    application().run(|cx: &mut App| {
        aera_agent_chat::init(cx);
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-q", Quit, None),
            gpui::KeyBinding::new("cmd-w", CloseWindow, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &CloseWindow, cx| {
            if let Some(window) = cx.active_window() {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        });
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.set_menus(vec![Menu {
            name: "Aera Chat".into(),
            items: vec![MenuItem::action("Quit", Quit)],
            disabled: false,
        }]);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(900.), px(820.)),
                cx,
            ))),
            window_min_size: Some(size(px(600.), px(520.))),
            titlebar: Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(12.))),
            }),
            ..Default::default()
        };

        cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| ChatView::new(window, cx));
            window.focus(&view.read(cx).input_focus_handle(cx), cx);
            view
        })
        .expect("failed to open GPUI window");
        cx.activate(true);
    });
}
