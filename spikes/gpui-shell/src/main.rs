//! Loudnorm GPUI spike (build plan §1a). Throwaway: no core logic, no audio.
//!
//! Flags:
//! - `--demo`: fill the queue with one row frozen in each state (screenshots).
//! - `--demo-batch`: queue the demo files as a real, animated batch.
//! - `--exit-after <secs>`: quit after a delay (CI launch test).
//! - `--exit-after-first-frame`: quit once the first frame is drawn (cold start).
//!
//! Every interesting event is printed to stdout as `KEY ...` so tests and CI
//! can grep it. Startup failures exit with a message (see `startup.rs`):
//! 2 = no usable display server, 3 = no window/renderer, 4 = no frame drawn.

// Release builds on Windows are GUI-subsystem (no console window). Logs still
// reach stdout when it is redirected, as the CI launch test does.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// Every `unsafe` needs `#[expect(unsafe_code, reason)]` and a SAFETY comment.
#![warn(unsafe_code)]

mod motion;
mod notify;
mod queue;
mod shell;
mod sidecar;
mod startup;

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gpui_kit::component::TitleBar;
use gpui_kit::*;

use crate::shell::{Options, ShellView};

pub static START: OnceLock<Instant> = OnceLock::new();

/// Minimal logger so GPUI's own `log` warnings and errors (portal failures,
/// renderer fallbacks) show up on stderr. `SPIKE_LOG=info|debug` for more.
struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        // GPUI reports notification delivery problems (e.g. macOS permission
        // denied) at info level; always show those.
        metadata.level() <= *LOG_LEVEL.get().unwrap_or(&log::LevelFilter::Warn)
            || (metadata.level() <= log::Level::Info && metadata.target().contains("notification"))
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!(
                "LOG {} {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}

static LOGGER: StderrLog = StderrLog;
static LOG_LEVEL: OnceLock<log::LevelFilter> = OnceLock::new();

fn init_logging() {
    let level = match std::env::var("SPIKE_LOG").as_deref() {
        Ok("debug") => log::LevelFilter::Debug,
        Ok("info") => log::LevelFilter::Info,
        _ => log::LevelFilter::Warn,
    };
    if log::set_logger(&LOGGER).is_ok() {
        // The `log` macros filter on max_level first, so let info through and
        // decide per target in `enabled`.
        log::set_max_level(level.max(log::LevelFilter::Info));
        LOG_LEVEL.set(level).ok();
    }
}

actions!(loudnorm_spike, [Quit]);

fn main() {
    START.get_or_init(Instant::now);
    init_logging();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let demo = args.iter().any(|a| a == "--demo");
    let demo_batch = args.iter().any(|a| a == "--demo-batch");
    let exit_after_first_frame = args.iter().any(|a| a == "--exit-after-first-frame");
    let exit_after = args
        .iter()
        .position(|a| a == "--exit-after")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok());

    println!(
        "START version={} os={} arch={}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );

    // Decide the display backend before GPUI connects (it panics otherwise).
    let windowing = startup::preflight();
    startup::start_watchdog();

    let app = application().with_assets(assets::Assets);
    #[cfg(target_os = "linux")]
    let app = match windowing {
        startup::Windowing::ForceX11 => {
            let mut env = GraphicalEnvironment::detect();
            env.wayland_display = None;
            app.with_windowing(WindowingRequest::Windowed(env))
        }
        startup::Windowing::Default => app,
    };
    #[cfg(not(target_os = "linux"))]
    let startup::Windowing::Default = windowing else {
        unreachable!("only Linux forces a backend")
    };

    app.run(move |cx: &mut App| {
            init(cx);
            // AppUserModelID on Windows (GPUI registers it, so toasts work
            // without a Start-menu shortcut); app name for Linux notifications.
            cx.set_app_identity(notify::IDENTIFIER, notify::APP_NAME);

            let quit_key = if cfg!(target_os = "macos") {
                "cmd-q"
            } else {
                "ctrl-q"
            };
            cx.bind_keys([KeyBinding::new(quit_key, Quit, None)]);
            cx.set_menus(vec![Menu {
                name: "Loudnorm GPUI Spike".into(),
                items: vec![MenuItem::action("Quit Loudnorm GPUI Spike", Quit)],
                disabled: false,
            }]);

            // Closing the last window quits the app on every OS.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    println!("EXIT last window closed");
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(760.), px(690.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(520.), px(420.))),
                app_id: Some(notify::IDENTIFIER.to_string()),
                ..TitleBar::window_options()
            };

            let opened = open_window(options, cx, |window, cx| {
                window.set_window_title("Loudnorm GPUI Spike");
                let view = cx.new(|cx| {
                    ShellView::new(
                        Options {
                            demo,
                            demo_batch,
                            exit_after_first_frame,
                        },
                        window,
                        cx,
                    )
                });
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    weak.update(cx, |this, cx| this.request_close(window, cx))
                        .unwrap_or(true)
                });
                view
            });
            if let Err(e) = opened {
                // `cx.quit()` here does not stop the Linux event loop (the
                // process would hang), so exit directly.
                startup::fail(
                    startup::EXIT_NO_WINDOW,
                    &format!(
                        "could not open a window: {e:#}. A GPU driver or a software renderer is                          needed (Linux: Mesa Vulkan or EGL; Windows: any D3D11 adapter, WARP                          included; macOS: Metal)."
                    ),
                );
            }
            cx.activate(true);

            if let Some(secs) = exit_after {
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_secs(secs))
                        .await;
                    println!("EXIT after {secs}s");
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
}
