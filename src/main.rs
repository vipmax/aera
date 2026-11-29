//! aera — a GPU-accelerated, panel-based workspace shell.

mod app;
mod content;
mod empty_panel;
mod files;
mod git;
mod global_search;
mod history;
mod history_view;
mod http_client;
mod icons;
mod layout;
mod markdown_preview;
mod panel;
mod settings;
mod settings_view;
mod storage;
mod theme;
mod watcher;
mod widgets;
mod workspace;

use std::sync::Arc;

use gpui::{
    App, Bounds, Focusable as _, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*,
    px, size,
};
use gpui_platform::application;

use app::AeraApp;
use settings::AppSettings;

const WINDOW_SIZE: (f32, f32) = (1160.0, 760.0);
const WINDOW_MIN_SIZE: (f32, f32) = (720.0, 420.0);
const TRAFFIC_LIGHT_POSITION: (f32, f32) = (14.0, 14.0);

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn set_macos_dock_icon() {
    use objc2::{AnyThread as _, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    const ICON_BYTES: &[u8] = include_bytes!("../assets/app_icon_1024.png");
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(ICON_BYTES);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    // SAFETY: `mtm` guarantees we are on the main AppKit thread and `image` is a valid NSImage.
    unsafe {
        NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image));
    }
}

fn main() {
    application().run(|cx: &mut App| {
        #[cfg(target_os = "macos")]
        set_macos_dock_icon();

        app::init(cx);
        cx.set_http_client(Arc::new(http_client::AeraHttpClient::new()));

        let db = storage::default_db_path().and_then(|p| storage::AppDatabase::open(&p).ok());
        let startup = db
            .as_ref()
            .map_or_default(storage::AppDatabase::load_startup_snapshot);
        let app_settings = AppSettings::from_json_str(startup.app_settings_json.as_deref());
        let saved_bounds = if app_settings.remember_window_bounds {
            startup.window_bounds.filter(|b| {
                b.x.is_finite() && b.y.is_finite() && b.width.is_finite() && b.height.is_finite()
            })
        } else {
            None
        };
        let bounds = match saved_bounds {
            Some(b) => Bounds::new(
                point(px(b.x), px(b.y)),
                size(
                    px(b.width.max(WINDOW_MIN_SIZE.0)),
                    px(b.height.max(WINDOW_MIN_SIZE.1)),
                ),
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
            let view = cx.new(|cx| AeraApp::new(db, startup, window, cx));
            window.focus(&view.focus_handle(cx), cx);
            view
        })
        .expect("failed to open the aera window");
        cx.activate(true);
    });
}
