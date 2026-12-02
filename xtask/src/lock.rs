//! `engine/engine.lock.toml`: the pinned FFmpeg build.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The triples the app ships for (the lock's `[targets.*]` keys).
pub const TARGETS: [&str; 4] = [
    "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
];

#[derive(Debug, Deserialize)]
pub struct Lock {
    pub ffmpeg: Ffmpeg,
    pub targets: BTreeMap<String, Target>,
}

#[derive(Debug, Deserialize)]
pub struct Ffmpeg {
    pub version: String,
    pub release_tag: String,
}

#[derive(Debug, Deserialize)]
pub struct Target {
    pub ffmpeg_asset: String,
    pub ffmpeg_sha256: String,
    pub ffprobe_asset: String,
    pub ffprobe_sha256: String,
}

/// One of the two engine executables, as pinned for one target.
pub struct Binary<'a> {
    /// `ffmpeg` or `ffprobe`.
    pub name: &'static str,
    pub asset: &'a str,
    /// Lower-case hex SHA-256; empty if the target is not published yet.
    pub sha256: &'a str,
}

impl Target {
    pub fn binaries(&self) -> [Binary<'_>; 2] {
        [
            Binary {
                name: "ffmpeg",
                asset: &self.ffmpeg_asset,
                sha256: &self.ffmpeg_sha256,
            },
            Binary {
                name: "ffprobe",
                asset: &self.ffprobe_asset,
                sha256: &self.ffprobe_sha256,
            },
        ]
    }
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives one level below the repo root")
        .to_path_buf()
}

pub fn load() -> Result<Lock, String> {
    let path = repo_root().join("engine/engine.lock.toml");
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))
}

impl Lock {
    pub fn target(&self, triple: &str) -> Result<&Target, String> {
        self.targets
            .get(triple)
            .ok_or_else(|| format!("engine.lock.toml has no [targets.{triple}]"))
    }
}

/// The triple this xtask binary was built for, in the lock's naming.
pub fn host_triple() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        (os, arch) => Err(format!(
            "no engine build for host {arch}-{os}; pass --target"
        )),
    }
}

pub fn exe_suffix(triple: &str) -> &'static str {
    if triple.contains("windows") {
        ".exe"
    } else {
        ""
    }
}

/// `engine/bin/<triple>/`, where `fetch-engine` installs.
pub fn install_dir(triple: &str) -> PathBuf {
    repo_root().join("engine/bin").join(triple)
}
