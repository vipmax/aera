//! aera — a GPU-accelerated, panel-based workspace shell.

mod app;
mod content;
mod empty_panel;
mod files;
mod git;
mod global_search;
mod history;
mod history_view;
mod icons;
mod layout;
mod panel;
mod storage;
mod theme;
mod watcher;
mod widgets;
mod workspace;

use gpui::{
    App, Bounds, Focusable as _, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*,
    px, size,
};
use gpui_platform::application;

use app::AeraApp;

const WINDOW_SIZE: (f32, f32) = (1160.0, 760.0);
const WINDOW_MIN_SIZE: (f32, f32) = (720.0, 420.0);
const TRAFFIC_LIGHT_POSITION: (f32, f32) = (14.0, 14.0);

fn main() {
    application().run(|cx: &mut App| {
        app::init(cx);

        let saved_bounds = storage::default_db_path()
            .and_then(|p| storage::Database::open(&p).ok())
            .and_then(|db| db.load_window_bounds().ok())
            .flatten()
            .filter(|b| {
                b.x.is_finite()
                    && b.y.is_finite()
                    && b.width.is_finite()
                    && b.height.is_finite()
            });
        let bounds = match saved_bounds {
            Some(b) => Bounds::new(
                point(px(b.x), px(b.y)),
                size(px(b.width.max(WINDOW_MIN_SIZE.0)), px(b.height.max(WINDOW_MIN_SIZE.1))),
            ),
            None => Bounds::centered(None, size(px(WINDOW_SIZE.0), px(WINDOW_SIZE.1)), cx),
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(WINDOW_MIN_SIZE.0), px(WINDOW_MIN_SIZE.1))),
            titlebar: Some(TitlebarOptions {
                title: Some("aera".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(
                    px(TRAFFIC_LIGHT_POSITION.0),
                    px(TRAFFIC_LIGHT_POSITION.1),
                )),
            }),
            ..Default::default()
        };

        cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| AeraApp::new(window, cx));
            window.focus(&view.focus_handle(cx), cx);
            view
        })
        .expect("failed to open the aera window");
        cx.activate(true);
    });
}
