//! Loudnorm: a thin GPUI layer over `loudnorm-core` (handoff decisions 3
//! and 6). The interface shows state and calls core methods; it adds no
//! core logic.
//!
//! Launch sequence (BACKLOG P5, D-39), in this order:
//! 1. the startup guard ([`platform::preflight`], watchdog);
//! 2. the single-instance lock, 3. journal recovery, 4. the engine with the
//!    journal as its spawn observer ([`backend::Backend::launch`]);
//! 5. the engine self-check, 6. the queue inside the app's tokio runtime,
//!    7. queue events forwarded to the UI thread ([`views::LoudnormApp`]);
//! 8. on exit, the queue is closed before the runtime ends.
//!
//! Test flags (no user-facing command-line mode, §4.5): `--exit-after
//! <secs>` quits after a delay, for the CI launch check.

// Release builds on Windows are GUI-subsystem (no console window). Logs
// still reach stderr when it is redirected, as the CI launch check does.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autosave;
mod backend;
mod notify;
mod platform;
mod view_model;
mod views;

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gpui_kit::component::TitleBar;
use gpui_kit::*;

use crate::backend::{Backend, Launch};
use crate::views::{AlreadyRunning, LoudnormApp};

/// Process start, for the first-frame time in the log.
pub static START: OnceLock<Instant> = OnceLock::new();

actions!(loudnorm, [Quit, OpenSettings, CloseSettings]);

/// The key context of the main window.
pub const KEY_CONTEXT: &str = "LoudnormApp";

/// The log folder (`<data dir>/logs`), once logging is set up; `None` if
/// there is no writable data directory. Settings → "Show log" opens it.
pub static LOG_DIR: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();

/// The local log (decision 10): stderr plus a 2 × 1 MB rotating file, via
/// `loudnorm_core::log`. `LOUDNORM_LOG=debug` adds debug lines to stderr.
fn init_logging() {
    let dir = platform::data_dir().map(|d| loudnorm_core::log::dir_in(&d));
    let file = loudnorm_core::log::init(dir.as_deref());
    LOG_DIR.get_or_init(|| {
        file.as_ref()
            .and_then(|f| f.parent().map(ToOwned::to_owned))
    });
    match &file {
        Some(f) => log::info!("log file {}", f.display()),
        None => log::warn!("no log file (no writable data directory); logging to stderr only"),
    }
}

fn main() {
    START.get_or_init(Instant::now);
    init_logging();
    log::info!(
        "{}",
        loudnorm_core::log::startup_line(env!("CARGO_PKG_VERSION"))
    );
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exit_after = args
        .iter()
        .position(|a| a == "--exit-after")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok());

    // 1. Startup guard: pick the display backend before GPUI connects (it
    // panics without a Wayland seat), and exit if no frame is ever drawn.
    let windowing = platform::preflight();
    platform::start_watchdog();

    // 2–4. Instance lock, journal recovery, engine.
    let launch = Backend::launch();

    let app = application().with_assets(assets::Assets);
    #[cfg(target_os = "linux")]
    let app = match windowing {
        platform::Windowing::ForceX11 => {
            let mut env = GraphicalEnvironment::detect();
            env.wayland_display = None;
            app.with_windowing(WindowingRequest::Windowed(env))
        }
        platform::Windowing::Default => app,
    };
    #[cfg(not(target_os = "linux"))]
    let platform::Windowing::Default = windowing else {
        unreachable!("only Linux forces a backend")
    };

    app.run(move |cx: &mut App| {
        init(cx);
        // App name for Linux notifications, AppUserModelID on Windows.
        cx.set_app_identity(platform::IDENTIFIER, platform::APP_NAME);
        let (quit_key, settings_key) = if cfg!(target_os = "macos") {
            ("cmd-q", "cmd-,")
        } else {
            ("ctrl-q", "ctrl-,")
        };
        cx.bind_keys([
            KeyBinding::new(quit_key, Quit, None),
            KeyBinding::new(settings_key, OpenSettings, Some(KEY_CONTEXT)),
            KeyBinding::new("escape", CloseSettings, Some(KEY_CONTEXT)),
        ]);
        cx.set_menus(vec![Menu {
            name: "Loudnorm".into(),
            items: vec![
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Loudnorm", Quit),
            ],
            disabled: false,
        }]);
        // Closing the last window quits the app on every OS.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                log::info!("last window closed, quitting");
                cx.quit();
            }
        })
        .detach();

        match launch {
            Launch::Ready(backend) => open_main_window(*backend, exit_after, cx),
            Launch::AlreadyRunning => open_already_running(cx),
        }
    });
}

fn fail_no_window(e: impl std::fmt::Display) -> ! {
    // `cx.quit()` does not stop the Linux event loop at this point
    // (the process would hang), so exit directly.
    platform::fail(
        platform::EXIT_NO_WINDOW,
        &format!(
            "could not open a window: {e:#}. A GPU driver or a software renderer is \
             needed (Linux: Mesa Vulkan or EGL; Windows: any Direct3D 11 adapter, WARP \
             included; macOS: Metal)."
        ),
    );
}

fn open_main_window(backend: Backend, exit_after: Option<u64>, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(760.), px(640.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(540.), px(460.))),
        app_id: Some(platform::MAIN_BINARY.to_owned()),
        ..TitleBar::window_options()
    };
    let opening = open_window(options, cx, move |window, cx| {
        window.set_window_title(platform::APP_NAME);
        let view =
            cx.new(|cx| LoudnormApp::new(backend, exit_after.map(Duration::from_secs), window, cx));
        let weak = view.downgrade();
        // Window close button, Alt+F4, WM_DELETE_WINDOW, Cmd+W.
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.request_close(window, cx))
                .unwrap_or(true)
        });
        view
    });
    cx.spawn(async move |cx| {
        let (handle, view) = match opening.await {
            Ok(pair) => pair,
            Err(e) => fail_no_window(e),
        };
        cx.update(|cx| {
            // App-level, so the macOS menu works even when nothing is focused.
            // Deferred: a key binding dispatches while the window is being updated,
            // and the window can't be updated again from inside that dispatch.
            let on_quit = view.clone();
            cx.on_action(move |_: &Quit, cx| {
                let view = on_quit.clone();
                cx.defer(move |cx| {
                    let updated = handle.update(cx, |_, window, cx| {
                        view.update(cx, |this, cx| this.quit_requested(window, cx));
                    });
                    if let Err(e) = updated {
                        log::warn!("quit: {e:#}");
                    }
                });
            });
            cx.on_action(move |_: &OpenSettings, cx| {
                let view = view.clone();
                cx.defer(move |cx| {
                    let updated = handle.update(cx, |_, window, cx| {
                        view.update(cx, |this, cx| this.show_settings(window, cx));
                    });
                    if let Err(e) = updated {
                        log::warn!("open settings: {e:#}");
                    }
                });
            });
            cx.activate(true);
        });
    })
    .detach();
}

fn open_already_running(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(440.), px(200.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        is_resizable: false,
        app_id: Some(platform::MAIN_BINARY.to_owned()),
        ..TitleBar::window_options()
    };
    let opening = open_window(options, cx, |window, cx| {
        window.set_window_title(platform::APP_NAME);
        cx.new(|cx| AlreadyRunning::new(window, cx))
    });
    // Nothing runs in this copy: quitting needs no prompt.
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.spawn(async move |cx| {
        if let Err(e) = opening.await {
            fail_no_window(e);
        }
        cx.update(|cx| cx.activate(true));
    })
    .detach();
}
