//! Startup guard: fail with a clear message instead of panicking or hanging.
//!
//! GPUI panics when the Wayland compositor has no `wl_seat`
//! (`gpui-pre-linux` `platform.rs:381`), and on Linux a failed window/renderer
//! leaves `cx.quit()` without effect, so the process hangs. The guard:
//!
//! 1. Linux, before GPUI connects: probe the Wayland compositor that
//!    `WAYLAND_DISPLAY` names. If it is unreachable or lacks `wl_seat` /
//!    `wl_compositor` / `xdg_wm_base`, fall back to X11 when `DISPLAY` is set
//!    (D-21: Wayland first, X11 fallback), else exit with code 2.
//! 2. Every OS: if the window cannot be opened (no Vulkan/EGL/D3D/Metal
//!    device), exit with code 3 (see `main.rs`).
//! 3. Every OS: a watchdog exits with code 4 if no frame is drawn within
//!    `WATCHDOG` (any other hang). `SPIKE_NO_WATCHDOG=1` disables it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Set when the first frame has been drawn.
pub static FIRST_FRAME_DONE: AtomicBool = AtomicBool::new(false);

const WATCHDOG: Duration = Duration::from_secs(30);

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const EXIT_NO_DISPLAY: i32 = 2;
pub const EXIT_NO_WINDOW: i32 = 3;
pub const EXIT_NO_FRAME: i32 = 4;

/// Prints the reason to stderr and stdout (CI greps stdout), then exits.
pub fn fail(code: i32, message: &str) -> ! {
    println!("STARTUP_FAILED code={code} {message}");
    eprintln!("Loudnorm GPUI spike could not start: {message}");
    std::process::exit(code);
}

pub fn start_watchdog() {
    if std::env::var_os("SPIKE_NO_WATCHDOG").is_some() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("startup-watchdog".into())
        .spawn(|| {
            std::thread::sleep(WATCHDOG);
            if !FIRST_FRAME_DONE.load(Ordering::SeqCst) {
                fail(
                    EXIT_NO_FRAME,
                    &format!(
                        "no frame was drawn within {} s. The renderer may be unusable \
                         (Linux: install Mesa for software Vulkan/EGL; VMs: enable 3D or use \
                         the basic display adapter).",
                        WATCHDOG.as_secs()
                    ),
                );
            }
        });
    if let Err(e) = spawned {
        println!("STARTUP watchdog not started: {e}");
    }
}

/// What `main` should ask GPUI for before it connects.
pub enum Windowing {
    /// Let GPUI pick from the environment (Wayland, then X11).
    Default,
    /// Wayland is unusable; start on X11 instead.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ForceX11,
}

#[cfg(not(target_os = "linux"))]
pub fn preflight() -> Windowing {
    Windowing::Default
}

#[cfg(target_os = "linux")]
pub fn preflight() -> Windowing {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let has_x11 = set("DISPLAY");
    if !set("WAYLAND_DISPLAY") {
        if has_x11 {
            println!("STARTUP backend=x11 (WAYLAND_DISPLAY not set)");
            return Windowing::Default;
        }
        fail(
            EXIT_NO_DISPLAY,
            "no display server: neither WAYLAND_DISPLAY nor DISPLAY is set.",
        );
    }
    if set("WAYLAND_SOCKET") {
        // An inherited socket can only be used once; leave it to GPUI.
        println!("STARTUP backend=wayland (WAYLAND_SOCKET inherited, not probed)");
        return Windowing::Default;
    }
    match wayland::probe() {
        Ok(()) => {
            println!("STARTUP backend=wayland (compositor has wl_seat)");
            Windowing::Default
        }
        Err(reason) if has_x11 => {
            println!("STARTUP backend=x11 fallback: Wayland unusable ({reason})");
            Windowing::ForceX11
        }
        Err(reason) => fail(
            EXIT_NO_DISPLAY,
            &format!("the Wayland compositor is unusable ({reason}) and no X11 DISPLAY is set."),
        ),
    }
}

#[cfg(target_os = "linux")]
mod wayland {
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    use wayland_client::protocol::wl_registry;
    use wayland_client::{Connection, Dispatch, QueueHandle};

    #[derive(Default)]
    struct Globals(Vec<String>);

    impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
        fn event(
            state: &mut Self,
            _: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { interface, .. } = event {
                state.0.push(interface);
            }
        }
    }

    /// Connects to `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` (or the absolute path),
    /// lists the globals and checks the ones GPUI needs. The connection is
    /// closed before GPUI makes its own.
    pub fn probe() -> Result<(), String> {
        let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
        let mut path = PathBuf::from(&display);
        if path.is_relative() {
            let runtime =
                std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
            path = PathBuf::from(runtime).join(display);
        }
        let stream = UnixStream::connect(&path)
            .map_err(|e| format!("cannot connect to {}: {e}", path.display()))?;
        let conn = Connection::from_socket(stream).map_err(|e| e.to_string())?;
        let mut queue = conn.new_event_queue();
        let _registry = conn.display().get_registry(&queue.handle(), ());
        let mut globals = Globals::default();
        queue
            .roundtrip(&mut globals)
            .map_err(|e| format!("registry roundtrip failed: {e}"))?;
        let missing: Vec<&str> = ["wl_seat", "wl_compositor", "xdg_wm_base"]
            .into_iter()
            .filter(|g| !globals.0.iter().any(|have| have == g))
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "compositor does not provide {}",
                missing.join(", ")
            ))
        }
    }
}
