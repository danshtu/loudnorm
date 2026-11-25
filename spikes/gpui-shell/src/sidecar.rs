//! Finds the bundled `ffmpeg` sidecar relative to the installed app and runs
//! `ffmpeg -version`, the way the real engine's `self_check` will.
//!
//! Layouts produced by `packaging/*.toml`:
//! - Windows (NSIS): `<install dir>\ffmpeg.exe`, next to the main exe.
//! - macOS (.app/.dmg): `Loudnorm GPUI Spike.app/Contents/MacOS/ffmpeg`, next
//!   to the main exe, so the packager signs it with the app.
//! - Linux (.deb/.AppImage): `<prefix>/lib/loudnorm-gpui-spike/ffmpeg`. Not
//!   `/usr/bin/ffmpeg`, which would clash with the distro `ffmpeg` package.
//! - Development (`cargo run`): `target/<profile>/ffmpeg`, next to the exe.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Name of the main binary; the Linux packages use it as the lib dir name.
pub const MAIN_BINARY: &str = "loudnorm-gpui-spike";

#[derive(Clone, Debug)]
pub enum EngineStatus {
    Ok { version_line: String, path: PathBuf },
    Missing { searched: Vec<PathBuf> },
    Broken { path: PathBuf, error: String },
}

impl EngineStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Ok { version_line, .. } => format!("Engine: {version_line}"),
            Self::Missing { .. } => "Engine: missing (sidecar not found)".to_string(),
            Self::Broken { error, .. } => format!("Engine: broken ({error})"),
        }
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }
}

fn sidecar_name() -> String {
    format!("ffmpeg{}", std::env::consts::EXE_SUFFIX)
}

/// Candidate locations, most specific first.
pub fn candidates(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if cfg!(target_os = "linux") {
        // deb: /usr/bin/<exe> -> /usr/lib/<main>/ffmpeg
        // AppImage: $APPDIR/usr/bin/<exe> -> $APPDIR/usr/lib/<main>/ffmpeg
        out.push(dir.join("../lib").join(MAIN_BINARY).join(sidecar_name()));
    }
    out.push(dir.join(sidecar_name()));
    out
}

pub fn resolve_and_check() -> EngineStatus {
    // dunce: same as canonicalize, but without the Windows `\\?\` prefix.
    let exe = match std::env::current_exe().and_then(dunce::canonicalize) {
        Ok(exe) => exe,
        Err(e) => {
            return EngineStatus::Broken {
                path: PathBuf::new(),
                error: format!("current_exe: {e}"),
            };
        }
    };
    let searched = candidates(&exe);
    let Some(path) = searched.iter().find(|p| p.is_file()).cloned() else {
        return EngineStatus::Missing { searched };
    };
    let path = dunce::canonicalize(&path).unwrap_or(path);
    let mut command = Command::new(&path);
    command.arg("-version");
    #[cfg(windows)]
    {
        // The app is a GUI-subsystem exe; without this flag every engine
        // call would flash a console window.
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    match command.output() {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let version_line = stdout.lines().next().unwrap_or("").trim().to_string();
            EngineStatus::Ok { version_line, path }
        }
        Ok(out) => EngineStatus::Broken {
            path,
            error: format!("exit status {}", out.status),
        },
        Err(e) => EngineStatus::Broken {
            path,
            error: e.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_include_exe_dir() {
        let exe = Path::new("/opt/app/bin/loudnorm-gpui-spike");
        let c = candidates(exe);
        assert!(c.contains(&PathBuf::from("/opt/app/bin").join(sidecar_name())));
        if cfg!(target_os = "linux") {
            assert_eq!(
                c[0],
                PathBuf::from("/opt/app/bin/../lib/loudnorm-gpui-spike/ffmpeg")
            );
        }
    }
}
