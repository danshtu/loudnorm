//! Platform details, ported from the GPUI spike (`spikes/gpui-shell`):
//! where the bundled engine is, the startup guard, reduced motion on
//! software renderers, and the app data directory.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The main binary's name. The Linux packages use it as the lib dir name and
/// the `.desktop` file name, so it is also the window's Wayland `app_id` /
/// X11 class (desktops match windows to their launcher by it).
pub const MAIN_BINARY: &str = "loudnorm";
/// Application identity (D-11): the bundle identifier, also the Windows
/// AppUserModelID.
pub const IDENTIFIER: &str = "io.github.danshtu.loudnorm";
pub const APP_NAME: &str = "Loudnorm";

// ---- the bundled engine -------------------------------------------------------

/// Where the sidecars were looked for, and where they are.
#[derive(Debug, Clone)]
pub struct EnginePaths {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// Every directory searched, most specific first (for the error detail).
    pub searched: Vec<PathBuf>,
    /// `false` if no candidate directory had `ffmpeg`; then `ffmpeg` and
    /// `ffprobe` point into the first candidate and the self-check fails.
    pub found: bool,
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Directories that may hold the sidecars, most specific first. Layouts
/// produced by `app/packaging/*.toml`:
/// - Windows (NSIS): next to `loudnorm.exe` in the install dir.
/// - macOS (`.app`): `Loudnorm.app/Contents/MacOS/`, next to the binary, so
///   the bundle's signature covers them.
/// - Linux `.deb`: `/usr/lib/loudnorm/`, beside `/usr/bin/loudnorm`. Not
///   `/usr/bin`, where `ffmpeg` would clash with the distro's package.
/// - Linux AppImage: `$APPDIR/usr/libexec/loudnorm/`, beside
///   `$APPDIR/usr/bin/loudnorm` (linuxdeploy rewrites ELF files under
///   `usr/lib`, which breaks the static engine).
/// - Development builds also try `engine/bin/<triple>/` of the repository,
///   where `cargo xtask fetch-engine` installs them.
///
/// On Linux the binary's own directory is never searched: for the `.deb`
/// that is `/usr/bin`, and a damaged install must show the engine error
/// rather than run the distro's ffmpeg (handoff decision 1).
pub fn engine_dirs(exe: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = exe.parent() {
        if cfg!(target_os = "linux") {
            dirs.push(dir.join("../lib").join(MAIN_BINARY));
            dirs.push(dir.join("../libexec").join(MAIN_BINARY));
        } else {
            dirs.push(dir.to_owned());
        }
    }
    if cfg!(debug_assertions)
        && let Some(triple) = host_triple()
    {
        dirs.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../engine/bin")
                .join(triple),
        );
    }
    dirs
}

/// The engine triple of this build, in `engine.lock.toml`'s naming.
fn host_triple() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

/// Finds the bundled `ffmpeg` and `ffprobe` next to the running app.
pub fn engine_paths() -> EnginePaths {
    // dunce: canonicalize without the Windows `\\?\` prefix.
    let exe = std::env::current_exe()
        .and_then(dunce::canonicalize)
        .unwrap_or_default();
    resolve_engine(&engine_dirs(&exe))
}

fn resolve_engine(searched: &[PathBuf]) -> EnginePaths {
    let ffmpeg = exe_name("ffmpeg");
    let ffprobe = exe_name("ffprobe");
    let found = searched.iter().find(|d| d.join(&ffmpeg).is_file());
    let dir = found.or(searched.first()).cloned().unwrap_or_default();
    let dir = dunce::canonicalize(&dir).unwrap_or(dir);
    EnginePaths {
        ffmpeg: dir.join(&ffmpeg),
        ffprobe: dir.join(&ffprobe),
        searched: searched.to_vec(),
        found: found.is_some(),
    }
}

// ---- X11 drops ------------------------------------------------------------------

/// The X11 window id behind `window`, if it is an X11 window. Captured on the
/// UI thread at drop time for [`complete_x11_drop`].
#[cfg(target_os = "linux")]
pub fn x11_window_id(window: &gpui_kit::Window) -> Option<u32> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
pub fn x11_window_id(_: &gpui_kit::Window) -> Option<u32> {
    None
}

/// The complete list of an X11 drop. GPUI (`gpui_platform_linux` 0.3.0,
/// `x11/client.rs`) reads only the first 4 KB of the `XDND_DATA` property it
/// fills on its window, so a drop of many long names loses the rest
/// silently (40 long Japanese names gave 17 rows). The property stays on the
/// window; this reads it whole. Runs off the UI thread (an X round trip).
pub fn complete_x11_drop(gpui_paths: Vec<PathBuf>, x11_window: Option<u32>) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(window) = x11_window {
        let full = x11_drop::read_property(window);
        return complete_drop(gpui_paths, full.as_deref());
    }
    let _ = x11_window;
    gpui_paths
}

/// How many bytes of `XDND_DATA` GPUI reads (1024 32-bit units).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const GPUI_X11_READ: usize = 4096;

/// GPUI's own parse of a drop list: each line through `Url::parse` and
/// `to_file_path`, dropping what fails. The same `url` crate version GPUI
/// uses, so the result is identical.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn gpui_parse(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| url::Url::parse(line).ok())
        .filter_map(|url| url.to_file_path().ok())
        .collect()
}

/// Uses the whole property `full` only when GPUI's list is exactly what
/// GPUI would have parsed from its first 4 KB: then GPUI's list came from
/// this property and was cut short. This covers a cut inside the last URI
/// (GPUI then has as many paths as the full list, the last one truncated)
/// and a one-path list, and never mixes in a stale property of another
/// drag. Anything else, including a property that fits in 4 KB, an
/// `INCR` placeholder (see below) or text that is not UTF-8, keeps GPUI's
/// list.
///
/// `INCR`: a source sends a list over its request-size limit (GTK: about
/// 256 KB, some 1000 long names) in pieces. GPUI does not support that
/// protocol and gets nothing; the app cannot read the pieces either (they
/// arrive as events on GPUI's own connection). Such a drop is lost on X11,
/// the fallback (D-21); Wayland and the file picker have no such limit.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn complete_drop(gpui: Vec<PathBuf>, full: Option<&[u8]>) -> Vec<PathBuf> {
    let Some(full) = full.filter(|f| f.len() > GPUI_X11_READ) else {
        return gpui;
    };
    let seen_by_gpui = std::str::from_utf8(&full[..GPUI_X11_READ])
        .ok()
        .map(gpui_parse);
    if seen_by_gpui.as_ref() != Some(&gpui) {
        return gpui;
    }
    match std::str::from_utf8(full) {
        Ok(text) => {
            let all = gpui_parse(text);
            log::info!(
                "X11 drop: GPUI read {} paths, the property holds {}",
                gpui.len(),
                all.len()
            );
            all
        }
        Err(_) => gpui,
    }
}

#[cfg(target_os = "linux")]
mod x11_drop {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

    /// The whole `XDND_DATA` property of `window`.
    pub fn read_property(window: u32) -> Option<Vec<u8>> {
        let (conn, _) = x11rb::connect(None)
            .map_err(|e| log::warn!("X11 drop: cannot connect: {e}"))
            .ok()?;
        let atom = conn
            .intern_atom(true, b"XDND_DATA")
            .ok()?
            .reply()
            .ok()?
            .atom;
        if atom == x11rb::NONE {
            return None;
        }
        // Lengths are in 32-bit units: up to 64 MiB.
        let reply = conn
            .get_property(false, window, atom, AtomEnum::ANY, 0, 1 << 24)
            .ok()?
            .reply()
            .ok()?;
        Some(reply.value)
    }
}

// ---- app data -----------------------------------------------------------------

/// The per-user data directory (instance lock, crash journal), named after
/// the identity of D-11. `None` if the platform has no home directory.
pub fn data_dir() -> Option<PathBuf> {
    let [qualifier, organization, application] = loudnorm_core::settings::PROJECT_ID;
    directories::ProjectDirs::from(qualifier, organization, application)
        .map(|d| d.data_dir().to_owned())
}

// ---- startup guard --------------------------------------------------------------

/// Set once the first frame has been drawn.
pub static FIRST_FRAME_DONE: AtomicBool = AtomicBool::new(false);

const WATCHDOG: Duration = Duration::from_secs(30);

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const EXIT_NO_DISPLAY: i32 = 2;
pub const EXIT_NO_WINDOW: i32 = 3;
pub const EXIT_NO_FRAME: i32 = 4;

/// Prints why the app cannot start and exits. A clear message instead of
/// GPUI's panic (no `wl_seat`) or hang (no renderer: `cx.quit()` has no
/// effect at that point on Linux).
pub fn fail(code: i32, message: &str) -> ! {
    log::error!("startup failed (exit {code}): {message}");
    println!("STARTUP_FAILED code={code} {message}");
    eprintln!("Loudnorm could not start: {message}");
    std::process::exit(code);
}

/// Exits with [`EXIT_NO_FRAME`] if no frame is drawn within 30 s (any
/// other startup hang). `LOUDNORM_NO_WATCHDOG=1` disables it.
pub fn start_watchdog() {
    if std::env::var_os("LOUDNORM_NO_WATCHDOG").is_some() {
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
                        "no frame was drawn within {} s. The graphics driver may be unusable \
                         (Linux: install Mesa for software Vulkan or EGL; virtual machines: \
                         enable 3D acceleration or use the basic display adapter).",
                        WATCHDOG.as_secs()
                    ),
                );
            }
        });
    if let Err(e) = spawned {
        log::warn!("startup watchdog not started: {e}");
    }
}

/// What to ask GPUI for before it connects to the display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Windowing {
    /// Let GPUI pick from the environment (Wayland, then X11).
    Default,
    /// Wayland is unusable; start on X11 instead (D-21).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ForceX11,
}

/// The startup guard's display check (Linux only; elsewhere GPUI always
/// has its native backend). Exits with [`EXIT_NO_DISPLAY`] if there is no
/// usable display server.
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

    /// Connects to `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` (or the absolute
    /// path), lists the globals and checks the ones GPUI needs. The
    /// connection is closed before GPUI makes its own.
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

// ---- reduced motion -------------------------------------------------------------

/// Device names of software rasterizers. GPUI flags llvmpipe and lavapipe
/// as software, but reports Windows WARP ("Microsoft Basic Render Driver",
/// vendor 0x1414) as a normal adapter.
const SOFTWARE_DEVICES: &[&str] = &[
    "llvmpipe",
    "lavapipe",
    "softpipe",
    "swiftshader",
    "basic render driver",
];

/// Whether to reduce motion, and why. With a software renderer every
/// animation frame is a full redraw on the CPU (the spike measured a
/// spinner at 19–65 % of a core), so the app shows text instead of a
/// spinner and redraws at most twice a second. `LOUDNORM_REDUCED_MOTION=1`
/// or `0` overrides the detection.
pub fn reduced_motion(renderer: Option<(&str, &str, bool)>) -> (bool, String) {
    match std::env::var("LOUDNORM_REDUCED_MOTION").as_deref() {
        Ok("1") => return (true, "forced by LOUDNORM_REDUCED_MOTION=1".into()),
        Ok("0") => return (false, "forced by LOUDNORM_REDUCED_MOTION=0".into()),
        _ => {}
    }
    match renderer {
        Some((device, driver, emulated)) if is_software(device, driver, emulated) => {
            (true, format!("software renderer: {device}"))
        }
        Some((device, _, _)) => (false, format!("hardware renderer: {device}")),
        // macOS reports no GPU details; Metal there is hardware.
        None => (false, "renderer not reported".into()),
    }
}

pub fn is_software(device: &str, driver: &str, emulated: bool) -> bool {
    let device = device.to_lowercase();
    emulated
        || SOFTWARE_DEVICES.iter().any(|s| device.contains(s))
        || driver.contains("0x1414") && device.contains("microsoft")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_dirs_cover_each_package_layout() {
        let exe = Path::new("/opt/app/bin").join(exe_name("loudnorm"));
        let dirs = engine_dirs(&exe);
        if cfg!(target_os = "linux") {
            // .deb: /usr/bin/loudnorm -> /usr/lib/loudnorm/ffmpeg; the
            // AppImage has the same layout under $APPDIR/usr.
            assert_eq!(dirs[0], PathBuf::from("/opt/app/bin/../lib/loudnorm"));
            // AppImage: $APPDIR/usr/libexec/loudnorm/ffmpeg.
            assert_eq!(dirs[1], PathBuf::from("/opt/app/bin/../libexec/loudnorm"));
            // Never next to the binary (/usr/bin): no distro ffmpeg.
            assert!(!dirs.contains(&PathBuf::from("/opt/app/bin")));
            assert_eq!(dirs.len(), if cfg!(debug_assertions) { 3 } else { 2 });
        } else {
            // macOS Contents/MacOS and the Windows install dir.
            assert_eq!(dirs[0], PathBuf::from("/opt/app/bin"));
        }
        if cfg!(debug_assertions) {
            assert!(dirs.last().unwrap().ends_with(host_triple().unwrap()));
        }
    }

    #[test]
    fn resolves_the_first_dir_with_ffmpeg() {
        let tmp = std::env::temp_dir().join(format!("loudnorm-app-test-{}", std::process::id()));
        let (empty, full) = (tmp.join("empty"), tmp.join("full"));
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join(exe_name("ffmpeg")), b"").unwrap();

        let paths = resolve_engine(&[empty.clone(), full.clone()]);
        assert!(paths.found);
        let full = dunce::canonicalize(&full).unwrap();
        assert_eq!(paths.ffmpeg, full.join(exe_name("ffmpeg")));
        assert_eq!(paths.ffprobe, full.join(exe_name("ffprobe")));

        let missing = resolve_engine(std::slice::from_ref(&empty));
        assert!(!missing.found);
        assert_eq!(missing.searched, vec![empty.clone()]);
        assert!(
            missing
                .ffmpeg
                .starts_with(dunce::canonicalize(&empty).unwrap())
        );
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn no_verbatim_prefix_on_windows() {
        let tmp = std::env::temp_dir();
        let paths = resolve_engine(&[tmp]);
        assert!(!paths.ffmpeg.to_string_lossy().starts_with(r"\\?\"));
    }

    // X11 drops (Linux only): Unix paths in file URIs.
    #[cfg(target_os = "linux")]
    /// A `text/uri-list` of `paths`, percent-encoded as file managers do.
    fn uri_list(paths: &[PathBuf]) -> Vec<u8> {
        let mut text = String::new();
        for p in paths {
            text.push_str(url::Url::from_file_path(p).unwrap().as_str());
            text.push_str("\r\n");
        }
        text.into_bytes()
    }

    #[cfg(target_os = "linux")]
    /// What GPUI gets from the first 4 KB of `full`.
    fn gpui_view(full: &[u8]) -> Vec<PathBuf> {
        let cut = &full[..full.len().min(GPUI_X11_READ)];
        gpui_parse(std::str::from_utf8(cut).unwrap())
    }

    #[cfg(target_os = "linux")]
    fn long_names(n: usize, from: usize) -> Vec<PathBuf> {
        (from..from + n)
            .map(|i| {
                PathBuf::from(format!(
                    "/home/u/音楽/とても長い日本語のファイル名を持つテスト用の音声ファイル番号{i:02}.wav"
                ))
            })
            .collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parses_uri_lists_like_gpui() {
        let list = "file:///tmp/t%C3%A9st%20%E9%9F%B3%E6%A5%BD%20file%20(1).wav\r\n\
                    # a comment\r\n\
                    file://localhost/tmp/a%20b.flac\r\n\
                    http://example.com/x.mp3\r\n\
                    file://otherhost/tmp/c.wav\r\n\r\n";
        assert_eq!(
            gpui_parse(list),
            vec![
                PathBuf::from("/tmp/tést 音楽 file (1).wav"),
                PathBuf::from("/tmp/a b.flac"),
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_cut_off_x11_list_is_completed() {
        let full_paths = long_names(40, 0);
        let full = uri_list(&full_paths);
        assert!(full.len() > 3 * GPUI_X11_READ);
        let seen = gpui_view(&full);
        assert!(seen.len() < 40, "GPUI is cut short");
        assert_eq!(complete_drop(seen, Some(&full)), full_paths);
        // Fits in 4 KB: GPUI's list is complete; nothing to do.
        let few = long_names(3, 0);
        let small = uri_list(&few);
        assert_eq!(complete_drop(gpui_view(&small), Some(&small)), few);
    }

    #[cfg(target_os = "linux")]
    /// The P5 re-review case: the 4 KB cut lands inside the **last** URI, so
    /// GPUI has as many paths as the property, the last one truncated (it
    /// showed "1 skipped — File not found" for a file that exists).
    #[test]
    fn a_cut_inside_the_last_uri_is_completed() {
        // Grow the list until its last URI straddles byte 4096.
        let mut n = 1;
        let (paths, full) = loop {
            let paths = long_names(n, 0);
            let full = uri_list(&paths);
            let last_start = full.len() - uri_list(&paths[n - 1..]).len();
            if last_start < GPUI_X11_READ && full.len() > GPUI_X11_READ + 2 {
                break (paths, full);
            }
            n += 1;
        };
        let seen = gpui_view(&full);
        assert_eq!(seen.len(), paths.len(), "same count");
        assert_ne!(seen.last(), paths.last(), "GPUI's last path is cut");
        assert_eq!(complete_drop(seen, Some(&full)), paths);
    }

    #[cfg(target_os = "linux")]
    /// With one path, "every path but the last matches" said nothing: a
    /// stale property of an earlier, bigger drag must not replace it.
    #[test]
    fn a_stale_property_never_replaces_a_one_path_drop() {
        let earlier = uri_list(&long_names(40, 100));
        let mine = vec![PathBuf::from("/home/u/one.wav")];
        assert_eq!(complete_drop(mine.clone(), Some(&earlier)), mine);
        // Nor a longer one.
        let mine = long_names(2, 0);
        assert_eq!(complete_drop(mine.clone(), Some(&earlier)), mine);
        assert_eq!(complete_drop(mine.clone(), None), mine);
    }

    #[cfg(target_os = "linux")]
    /// An `INCR` transfer leaves a 4-byte size where the list would be:
    /// GPUI parses nothing from it and the app keeps that (documented limit).
    #[test]
    fn an_incr_placeholder_is_left_alone() {
        let incr = 300_000u32.to_ne_bytes();
        let seen = std::str::from_utf8(&incr)
            .map(gpui_parse)
            .unwrap_or_default();
        assert_eq!(complete_drop(seen.clone(), Some(&incr)), seen);
        // Not UTF-8 beyond GPUI's 4 KB: GPUI's list stays.
        let mut bad = uri_list(&long_names(40, 0));
        bad.push(0xff);
        let seen = gpui_view(&bad);
        assert_eq!(complete_drop(seen.clone(), Some(&bad)), seen);
    }

    #[test]
    fn detects_software_renderers() {
        assert!(is_software(
            "llvmpipe (LLVM 20.1.2, 256 bits)",
            "llvmpipe",
            true
        ));
        assert!(is_software("llvmpipe (LLVM 23.1.4)", "llvmpipe", false));
        assert!(is_software(
            "Microsoft Basic Render Driver",
            "Unknown Vendor (ID: 0x1414)",
            false
        ));
        assert!(!is_software(
            "AMD Radeon Graphics (RADV REMBRANDT)",
            "radv",
            false
        ));
        assert!(!is_software("NVIDIA GeForce RTX 4070", "NVIDIA", false));
        assert!(!is_software("Intel(R) UHD Graphics 620", "Intel", false));
    }

    #[test]
    fn data_dir_uses_the_app_identity() {
        if let Some(dir) = data_dir() {
            assert!(dir.to_string_lossy().contains("loudnorm"));
        }
    }
}
