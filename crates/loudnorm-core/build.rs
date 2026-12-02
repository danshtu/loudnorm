//! Embeds the pinned engine hashes of the build target (P6 launch check).
//!
//! Reads `engine/engine.lock.toml` (kept in a flat `key = "value"` form, so
//! no TOML parser is needed) and writes `pinned_hashes.rs` with the SHA-256
//! of `ffmpeg` and `ffprobe` for `$TARGET`, or `None` when the lock has no
//! entry for it (or the entry is not published yet).

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let lock = manifest.join("../../engine/engine.lock.toml");
    println!("cargo:rerun-if-changed={}", lock.display());
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    let text = std::fs::read_to_string(&lock).unwrap_or_default();

    let wanted = format!("[targets.{target}]");
    let mut in_section = false;
    let (mut ffmpeg, mut ffprobe) = (String::new(), String::new());
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line == wanted;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_ascii_lowercase();
        match key.trim() {
            "ffmpeg_sha256" => ffmpeg = value,
            "ffprobe_sha256" => ffprobe = value,
            _ => {}
        }
    }
    let is_hash = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let code = if is_hash(&ffmpeg) && is_hash(&ffprobe) {
        format!(
            "Some(PinnedHashes {{ target: {target:?}, ffmpeg: {ffmpeg:?}, ffprobe: {ffprobe:?} }})"
        )
    } else {
        "None".to_owned()
    };
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets it"));
    std::fs::write(out.join("pinned_hashes.rs"), code).expect("writing pinned_hashes.rs");
}
