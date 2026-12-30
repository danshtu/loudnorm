//! Platform identity, paths, and bundled FFmpeg lookup for Loudnorm Live (D-61).

use std::path::{Path, PathBuf};

/// Binary name & Wayland/X11 app_id (matches `app/packaging/*.toml`).
pub const MAIN_BINARY: &str = "loudnorm";
/// Bundle identifier (D-11), matches `app/packaging/*.toml` and Info.plist.
pub const IDENTIFIER: &str = "io.github.danshtu.loudnorm";
/// User-visible application name.
pub const APP_NAME: &str = "Loudnorm Live";

/// Per-user application data directory (logs, lock, journal).
#[must_use]
pub fn data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("io.github", "danshtu", "loudnorm")
        .map(|p| p.data_local_dir().to_path_buf())
}

/// OS cache directory for decoded 48 kHz stereo PCM (`03` §3.1, never inside sets).
#[must_use]
pub fn pcm_cache_dir() -> PathBuf {
    directories::ProjectDirs::from("io.github", "danshtu", "loudnorm-live")
        .map(|p| p.cache_dir().join("pcm"))
        .unwrap_or_else(|| std::env::temp_dir().join("loudnorm-live-pcm"))
}

/// Bundled `ffmpeg` and `ffprobe` paths.
#[derive(Debug, Clone)]
pub struct EnginePaths {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub found: bool,
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn host_triple() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

/// Finds the bundled `ffmpeg` and `ffprobe` sidecars (packaged or dev `engine/bin/<triple>`).
#[must_use]
pub fn engine_paths() -> EnginePaths {
    let exe = std::env::current_exe()
        .and_then(dunce::canonicalize)
        .unwrap_or_default();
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

    let ffmpeg = exe_name("ffmpeg");
    let ffprobe = exe_name("ffprobe");
    let found = dirs.iter().find(|d| d.join(&ffmpeg).is_file());
    let dir = found.or(dirs.first()).cloned().unwrap_or_default();
    let dir = dunce::canonicalize(&dir).unwrap_or(dir);
    EnginePaths {
        ffmpeg: dir.join(&ffmpeg),
        ffprobe: dir.join(&ffprobe),
        found: found.is_some(),
    }
}

/// Reveals `path` in Finder / system file manager.
pub fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}
