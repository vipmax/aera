//! aera — a GPU-accelerated, panel-based workspace shell.

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod content;
mod empty_panel;
mod file_ops;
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
mod project_backend;
mod remote_acp;
mod remote_terminal;
mod settings;
mod settings_view;
mod storage;
mod theme;
mod update;
#[cfg(target_os = "macos")]
mod video_player;
mod video_viewer;
mod watcher;
mod widgets;
mod workspace;

#[cfg(any(target_os = "macos", test))]
use std::ffi::OsStr;
#[cfg(any(target_os = "macos", test))]
use std::path::Path;
use std::sync::Arc;

use gpui::{
    App, Bounds, Focusable as _, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*,
    px, size,
};
use gpui_platform::application;

use app::AeraApp;
use settings::{AppSettings, DockBounceMode};

const WINDOW_SIZE: (f32, f32) = (1160.0, 760.0);
const WINDOW_MIN_SIZE: (f32, f32) = (720.0, 420.0);
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_POSITION: (f32, f32) = (14.0, 14.0);

#[cfg(any(target_os = "macos", test))]
fn has_macos_bundle_icon(exe_path: Option<&Path>) -> bool {
    let Some(exe) = exe_path else {
        return false;
    };
    let Some(macos_dir) = exe.parent() else {
        return false;
    };
    if macos_dir.file_name() != Some(OsStr::new("MacOS")) {
        return false;
    }
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    if contents_dir.file_name() != Some(OsStr::new("Contents")) {
        return false;
    }
    let Some(bundle_dir) = contents_dir.parent() else {
        return false;
    };
    bundle_dir.extension() == Some(OsStr::new("app"))
        && contents_dir.join("Resources/AppIcon.icns").is_file()
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn set_macos_dock_icon() {
    use objc2::{AnyThread as _, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    const ICON_BYTES: &[u8] = include_bytes!("../assets/app_icon_1024.png");

    // When launched from an `.app` bundle that ships `AppIcon.icns`, let macOS
    // keep rendering the native bundle icon instead of wrapping a runtime `NSImage`.
    if has_macos_bundle_icon(std::env::current_exe().ok().as_deref()) {
        return;
    }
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

#[cfg(all(target_os = "macos", not(test)))]
pub(crate) fn request_macos_dock_bounce(mode: DockBounceMode) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};

    let request_type = match mode {
        DockBounceMode::Off => return,
        DockBounceMode::Once => NSRequestUserAttentionType::InformationalRequest,
        DockBounceMode::Continuous => NSRequestUserAttentionType::CriticalRequest,
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    if !app.isActive() {
        let _ = app.requestUserAttention(request_type);
    }
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn request_macos_dock_bounce(_mode: DockBounceMode) {}

#[cfg(all(target_os = "macos", not(test)))]
pub(crate) fn play_attention_sound(
    reason: aera_agent_chat::AgentAttentionReason,
    _cx: &mut gpui::App,
) {
    use std::cell::RefCell;

    use aera_agent_chat::AgentAttentionReason;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::NSSound;
    use objc2_foundation::NSString;

    struct CachedSounds {
        tink: Option<Retained<NSSound>>,
        basso: Option<Retained<NSSound>>,
        pop: Option<Retained<NSSound>>,
    }

    thread_local! {
        static SOUNDS: RefCell<Option<CachedSounds>> = const { RefCell::new(None) };
    }

    if MainThreadMarker::new().is_none() {
        return;
    }

    SOUNDS.with(|slot| {
        let mut guard = slot.borrow_mut();
        let sounds = guard.get_or_insert_with(|| CachedSounds {
            tink: NSSound::soundNamed(&NSString::from_str("Tink")),
            basso: NSSound::soundNamed(&NSString::from_str("Basso")),
            pop: NSSound::soundNamed(&NSString::from_str("Pop")),
        });
        let sound = match reason {
            AgentAttentionReason::TurnFinished => sounds.tink.as_deref(),
            AgentAttentionReason::TurnFailed => sounds.basso.as_deref(),
            AgentAttentionReason::PermissionRequested => sounds.pop.as_deref(),
        };
        if let Some(sound) = sound {
            if sound.isPlaying() {
                let _ = sound.stop();
            }
            let _ = sound.play();
        }
    });
}

#[cfg(all(not(target_os = "macos"), not(test)))]
pub(crate) fn play_attention_sound(
    _reason: aera_agent_chat::AgentAttentionReason,
    cx: &mut gpui::App,
) {
    if let Some(handle) = cx.windows().into_iter().next() {
        let _ = handle.update(cx, |_, window, _| {
            window.play_system_bell();
        });
    }
}

#[cfg(test)]
pub(crate) fn play_attention_sound(
    _reason: aera_agent_chat::AgentAttentionReason,
    _cx: &mut gpui::App,
) {
}

fn main() {
    application().run(|cx: &mut App| {
        #[cfg(target_os = "macos")]
        set_macos_dock_icon();

        app::init(cx);
        aera_markdown_preview::set_image_disk_cache_dir(storage::default_image_cache_dir(), cx);
        let http_client = Arc::new(http_client::AeraHttpClient::new());
        cx.set_http_client(http_client.clone());
        cx.background_executor()
            .spawn(async move {
                http_client.warmup();
                aera_agent_chat::warm_login_shell_path();
            })
            .detach();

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
            app_id: Some("dev.aera.app".into()),
            #[cfg(target_os = "linux")]
            window_decorations: Some(gpui::WindowDecorations::Client),
            titlebar: Some(TitlebarOptions {
                title: Some("aera".into()),
                appears_transparent: true,
                #[cfg(target_os = "macos")]
                traffic_light_position: Some(point(
                    px(TRAFFIC_LIGHT_POSITION.0),
                    px(TRAFFIC_LIGHT_POSITION.1),
                )),
                #[cfg(not(target_os = "macos"))]
                traffic_light_position: None,
            }),
            ..Default::default()
        };

        let db_for_migration = db.clone();
        cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| AeraApp::new(db, startup, window, cx));
            window.focus(&view.focus_handle(cx), cx);
            view
        })
        .detach_and_log_err(cx);
        if let Some(db) = db_for_migration {
            // Defer one-time startup migrations slightly so initial session list loads and
            // immediate user interactions are not blocked behind a full-DB scan or `VACUUM`.
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                db.run_startup_migrations_async();
            })
            .detach();
        }
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::has_macos_bundle_icon;

    #[test]
    fn has_macos_bundle_icon_detects_app_bundle_and_ignores_bare_binary() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir().join(format!("aera-bundle-icon-test-{nanos}"));
        let exe = root.join("Aera.app/Contents/MacOS/aera");
        let icon = root.join("Aera.app/Contents/Resources/AppIcon.icns");
        fs::create_dir_all(exe.parent().expect("macos dir")).expect("mkdir macos");
        assert!(!has_macos_bundle_icon(Some(&exe)));

        fs::create_dir_all(icon.parent().expect("resources dir")).expect("mkdir resources");
        fs::write(&icon, b"icns").expect("write icon");
        assert!(has_macos_bundle_icon(Some(&exe)));

        let bare = root.join("target/release/aera");
        assert!(!has_macos_bundle_icon(Some(&bare)));
        assert!(!has_macos_bundle_icon(None));

        let _ = fs::remove_dir_all(&root);
    }
}
