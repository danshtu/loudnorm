//! Loudnorm Live: GPUI desktop binary (`02`–`05`, D-61).
//! Thin UI layer over `loudnorm-live` and `loudnorm-core`.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod backend;
mod drop_fix;
mod keys;
mod platform;
mod theme;
mod ui;
mod waveform_img;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use loudnorm_live::types::Intent;

use crate::backend::{Launch, LiveBackend};
use crate::ui::LiveApp;

actions!(
    loudnorm_live,
    [
        Quit,
        OpenSettings,
        NewSetAction,
        DuplicateSetAction,
        OpenFromDiskAction,
        AddFilesAction
    ]
);

fn init_logging() -> Option<PathBuf> {
    let dir = platform::data_dir().map(|d| loudnorm_core::log::dir_in(&d));
    loudnorm_core::log::init(dir.as_deref())
}

fn main() {
    let started = Instant::now();
    let log_path = init_logging();
    log::info!(
        "{}",
        loudnorm_core::log::startup_line(env!("CARGO_PKG_VERSION"))
    );
    if let Some(ref path) = log_path {
        log::info!("log file: {}", path.display());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exit_after = args
        .iter()
        .position(|a| a == "--exit-after")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok());

    // Any positional `.loudnormset` argument opens that set on launch.
    let open_set_arg: Option<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .find(|p| p.extension().is_some_and(|e| e == "loudnormset") && p.is_dir());

    let launch = LiveBackend::launch(log_path);

    let app = application().with_assets(assets::Assets);
    app.run(move |cx: &mut App| {
        init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        drop_fix::install(cx).detach();
        cx.set_app_identity(platform::IDENTIFIER, platform::APP_NAME);

        let quit_key = if cfg!(target_os = "macos") {
            "cmd-q"
        } else {
            "ctrl-q"
        };
        cx.bind_keys([KeyBinding::new(quit_key, Quit, None)]);
        cx.set_menus(vec![
            Menu {
                name: platform::APP_NAME.into(),
                items: vec![
                    MenuItem::action("Settings…", OpenSettings),
                    MenuItem::separator(),
                    MenuItem::action("Quit Loudnorm Live", Quit),
                ],
                disabled: false,
            },
            Menu {
                name: "File".into(),
                items: vec![
                    MenuItem::action("New Set", NewSetAction),
                    MenuItem::action("Duplicate Set", DuplicateSetAction),
                    MenuItem::action("Open Set from Disk…", OpenFromDiskAction),
                    MenuItem::separator(),
                    MenuItem::action("Add Files…", AddFilesAction),
                ],
                disabled: false,
            },
        ]);

        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        match launch {
            Launch::Ready(mut backend) => {
                if let Some(set_path) = open_set_arg {
                    backend.dispatch(Intent::OpenFromDisk(set_path));
                }
                open_main_window(*backend, exit_after, started, cx);
            }
            Launch::AlreadyRunning => open_already_running(cx),
        }
    });
}

fn open_main_window(backend: LiveBackend, exit_after: Option<u64>, started: Instant, cx: &mut App) {
    // Reference size 1280 × 800, minimum 960 × 640 (`04` §1).
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(960.), px(640.))),
        app_id: Some(platform::MAIN_BINARY.to_owned()),
        ..TitleBar::window_options()
    };

    let opening = open_window(options, cx, move |window, cx| {
        window.set_window_title(platform::APP_NAME);
        let view =
            cx.new(|cx| LiveApp::new(backend, exit_after.map(Duration::from_secs), window, cx));
        let weak = view.downgrade();
        window.on_window_should_close(cx, move |_window, cx| {
            let _ = weak.update(cx, |this, _| this.shutdown());
            true
        });
        eprintln!("first frame after {} ms", started.elapsed().as_millis());
        view
    });

    cx.spawn(async move |cx| {
        let Ok((handle, view)) = opening.await else {
            std::process::exit(1);
        };
        cx.update(|cx| {
            let v_quit = view.clone();
            cx.on_action(move |_: &Quit, cx| {
                let v = v_quit.clone();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, _, cx| {
                        v.update(cx, |this, _| this.shutdown());
                    });
                    cx.quit();
                });
            });
            let v_set = view.clone();
            cx.on_action(move |_: &OpenSettings, cx| {
                let v = v_set.clone();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        v.update(cx, |this, cx| this.show_settings(window, cx));
                    });
                });
            });
            let v_new = view.clone();
            cx.on_action(move |_: &NewSetAction, cx| {
                let v = v_new.clone();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        v.update(cx, |this, cx| this.trigger_new_set(window, cx));
                    });
                });
            });
            let v_dup = view.clone();
            cx.on_action(move |_: &DuplicateSetAction, cx| {
                let v = v_dup.clone();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        v.update(cx, |this, cx| this.trigger_duplicate_set(window, cx));
                    });
                });
            });
            let v_open = view.clone();
            cx.on_action(move |_: &OpenFromDiskAction, cx| {
                let v = v_open.clone();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        v.update(cx, |this, cx| this.prompt_open_from_disk(window, cx));
                    });
                });
            });
            let v_add = view.clone();
            cx.on_action(move |_: &AddFilesAction, cx| {
                let v = v_add.clone();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        v.update(cx, |this, cx| this.prompt_add_files(window, cx));
                    });
                });
            });
            cx.activate(true);
        });
    })
    .detach();
}

struct AlreadyRunningView;
impl Render for AlreadyRunningView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(theme::bg_top())
            .text_color(theme::text_primary())
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .text_size(px(14.))
            .child("Loudnorm Live is already running.")
    }
}

fn open_already_running(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(420.), px(160.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        is_resizable: false,
        app_id: Some(platform::MAIN_BINARY.to_owned()),
        ..TitleBar::window_options()
    };
    let opening = open_window(options, cx, |window, cx| {
        window.set_window_title(platform::APP_NAME);
        cx.new(|_| AlreadyRunningView)
    });
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.spawn(async move |cx| {
        let _ = opening.await;
        cx.update(|cx| cx.activate(true));
    })
    .detach();
}
