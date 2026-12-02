//! `cargo xtask verify-engine`: check an engine build against the lock.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Opts, deps, lock, sha256_file};

/// Every PCM layout is decoded and encoded, so a lossless source keeps its
/// exact sample format.
const PCM: [&str; 14] = [
    "pcm_u8",
    "pcm_s8",
    "pcm_s16le",
    "pcm_s16be",
    "pcm_s24le",
    "pcm_s24be",
    "pcm_s32le",
    "pcm_s32be",
    "pcm_f32le",
    "pcm_f32be",
    "pcm_f64le",
    "pcm_f64be",
    "pcm_alaw",
    "pcm_mulaw",
];

const ENCODERS: [&str; 7] = [
    "flac",
    "alac",
    "aac",
    "libmp3lame",
    "libopus",
    "libvorbis",
    "wmav2",
];

const DECODERS: [&str; 9] = [
    "flac", "alac", "aac", "mp3", "mp3float", "vorbis", "opus", "wmav1", "wmav2",
];

const REQUIRED_DEMUXERS: [&str; 8] = ["wav", "aiff", "flac", "mp3", "mov", "aac", "ogg", "asf"];

const REQUIRED_MUXERS: [&str; 11] = [
    "wav", "aiff", "flac", "mp3", "ipod", "mp4", "adts", "ogg", "opus", "asf", "null",
];

/// All 12 filters from the brief.
const REQUIRED_FILTERS: [&str; 12] = [
    "loudnorm",
    "aresample",
    "aformat",
    "anull",
    "abuffer",
    "abuffersink",
    "volume",
    "sine",
    "anoisesrc",
    "atrim",
    "apad",
    "amix",
];

/// Round-trip encodes: (file name, encoder args, codec ffprobe must report).
const ENCODE_CASES: [(&str, &[&str], &str); 14] = [
    ("s24.wav", &["-c:a", "pcm_s24le"], "pcm_s24le"),
    ("u8.wav", &["-c:a", "pcm_u8"], "pcm_u8"),
    ("alaw.wav", &["-c:a", "pcm_alaw"], "pcm_alaw"),
    ("f64.wav", &["-c:a", "pcm_f64le"], "pcm_f64le"),
    ("s16.aiff", &["-c:a", "pcm_s16be"], "pcm_s16be"),
    ("f32be.aiff", &["-c:a", "pcm_f32be"], "pcm_f32be"),
    ("x.flac", &["-c:a", "flac"], "flac"),
    ("alac.m4a", &["-c:a", "alac"], "alac"),
    ("aac.m4a", &["-c:a", "aac", "-b:a", "192k"], "aac"),
    ("x.aac", &["-c:a", "aac", "-b:a", "192k"], "aac"),
    ("x.mp3", &["-c:a", "libmp3lame", "-b:a", "192k"], "mp3"),
    ("x.ogg", &["-c:a", "libvorbis", "-q:a", "5"], "vorbis"),
    ("x.opus", &["-c:a", "libopus", "-b:a", "128k"], "opus"),
    ("x.wma", &["-c:a", "wmav2", "-b:a", "128k"], "wmav2"),
];

/// A 1 kHz sine at −20 dBFS peak (the `sine` source is −18.06 dBFS; ×0.8 → 0.1)
/// reads −23.0 LUFS (ITU-R BS.1770: a full-scale 1 kHz sine is −3.01 LKFS).
const SMOKE_SOURCE: &str = "sine=frequency=1000:sample_rate=48000:duration=10";
const SMOKE_FILTER: &str = "volume=0.8,loudnorm=print_format=json";
const SMOKE_EXPECTED_I: f64 = -23.0;
const SMOKE_TOLERANCE: f64 = 0.5;

pub fn run(opts: &Opts) -> Result<(), String> {
    let lock = lock::load()?;
    let target = lock.target(&opts.target)?;
    let triple = opts.target.as_str();
    let exe = lock::exe_suffix(triple);

    let path_of = |name: &str, asset: &str| -> PathBuf {
        match &opts.dir {
            Some(d) => d.join(asset),
            None => lock::install_dir(triple).join(format!("{name}{exe}")),
        }
    };
    let [ff, fp] = target.binaries();
    let ffmpeg = std::path::absolute(path_of(ff.name, ff.asset))
        .map_err(|e| format!("resolving ffmpeg path: {e}"))?;
    let ffprobe = std::path::absolute(path_of(fp.name, fp.asset))
        .map_err(|e| format!("resolving ffprobe path: {e}"))?;
    for p in [&ffmpeg, &ffprobe] {
        if !p.is_file() {
            return Err(format!(
                "{} not found (run `cargo xtask fetch-engine --target {triple}` first)",
                p.display()
            ));
        }
    }

    println!(
        "verify-engine: {triple}, FFmpeg {} ({})",
        lock.ffmpeg.version, lock.ffmpeg.release_tag
    );

    // 1. Hashes.
    if opts.skip_hash {
        println!("[skip] sha256: --skip-hash (unpublished build)");
    } else {
        for (b, p) in [(&ff, &ffmpeg), (&fp, &ffprobe)] {
            if b.sha256.is_empty() {
                return Err(format!(
                    "engine.lock.toml has no {}_sha256 for {triple}",
                    b.name
                ));
            }
            let got = sha256_file(p)?;
            if got != b.sha256 {
                return Err(format!(
                    "SHA-256 MISMATCH for {}\n  expected {}\n  got      {got}",
                    p.display(),
                    b.sha256
                ));
            }
        }
        println!("[ok] sha256: ffmpeg and ffprobe match the lock");
    }

    // 2. Dynamic dependencies (static check; does not run the binary).
    for p in [&ffmpeg, &ffprobe] {
        let libs = deps::check_system_only(p, triple)?;
        let shown = if libs.is_empty() {
            "none (static)".to_owned()
        } else {
            libs.join(", ")
        };
        println!(
            "[ok] dynamic deps of {}: {shown}",
            p.file_name().unwrap_or_default().to_string_lossy()
        );
    }

    // Everything below executes the binaries.
    let host = lock::host_triple()?;
    let runnable =
        triple == host || (host == "aarch64-apple-darwin" && triple == "x86_64-apple-darwin");
    if !runnable {
        return Err(format!(
            "cannot execute {triple} binaries on a {host} host; run verify-engine on a {triple} machine"
        ));
    }

    // 3. Version.
    for (name, p) in [("ffmpeg", &ffmpeg), ("ffprobe", &ffprobe)] {
        let out = capture(p, &["-hide_banner", "-version"])?;
        let first = out.lines().next().unwrap_or_default();
        let ver = first
            .strip_prefix(&format!("{name} version "))
            .and_then(|r| r.split_whitespace().next());
        if ver != Some(lock.ffmpeg.version.as_str()) {
            return Err(format!(
                "{name} -version reports {first:?}; expected version {}",
                lock.ffmpeg.version
            ));
        }
    }
    println!(
        "[ok] version: ffmpeg and ffprobe report {}",
        lock.ffmpeg.version
    );

    // 4. Licence.
    let buildconf = capture(&ffmpeg, &["-hide_banner", "-buildconf"])?;
    for flag in ["--enable-gpl", "--enable-nonfree", "--enable-version3"] {
        if buildconf.split_whitespace().any(|w| w == flag) {
            return Err(format!("-buildconf contains {flag}"));
        }
    }
    let licence = capture(&ffmpeg, &["-hide_banner", "-L"])?;
    let licence = licence.split_whitespace().collect::<Vec<_>>().join(" ");
    if !licence.contains("GNU Lesser General Public License as published")
        || !licence.contains("either version 2.1 of the License")
    {
        return Err(format!("ffmpeg -L is not LGPL 2.1 or later:\n{licence}"));
    }
    println!("[ok] licence: LGPL 2.1 or later; no --enable-gpl/--enable-nonfree/--enable-version3");

    // 5. Components.
    check_listed(&ffmpeg, "-filters", &REQUIRED_FILTERS)?;
    let encoders: Vec<&str> = PCM.iter().chain(&ENCODERS).copied().collect();
    let decoders: Vec<&str> = PCM.iter().chain(&DECODERS).copied().collect();
    check_listed(&ffmpeg, "-encoders", &encoders)?;
    check_listed(&ffmpeg, "-decoders", &decoders)?;
    check_listed(&ffmpeg, "-demuxers", &REQUIRED_DEMUXERS)?;
    check_listed(&ffmpeg, "-muxers", &REQUIRED_MUXERS)?;

    // 6. Smoke: measure a known tone with loudnorm.
    let out = capture(
        &ffmpeg,
        &[
            "-hide_banner",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            SMOKE_SOURCE,
            "-af",
            SMOKE_FILTER,
            "-f",
            "null",
            "-",
        ],
    )?;
    let input_i = loudnorm_input_i(&out)?;
    if (input_i - SMOKE_EXPECTED_I).abs() > SMOKE_TOLERANCE {
        return Err(format!(
            "smoke: input_i {input_i} LUFS, expected {SMOKE_EXPECTED_I} ± {SMOKE_TOLERANCE}"
        ));
    }
    println!("[ok] smoke: 10 s −20 dBFS 1 kHz sine measured input_i = {input_i} LUFS");

    // 7. Encode each output format, probe it, decode it back.
    let tmp = std::env::temp_dir().join(format!("loudnorm-verify-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let result = encode_round_trips(&ffmpeg, &ffprobe, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    result?;

    println!("verify-engine: all checks passed for {triple}");
    println!("LOUDNORM_FFMPEG={}", ffmpeg.display());
    println!("LOUDNORM_FFPROBE={}", ffprobe.display());
    Ok(())
}

/// Runs `exe args`, returns stdout + stderr; fails on a non-zero exit.
fn capture(exe: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(exe)
        .args(args)
        .output()
        .map_err(|e| format!("running {}: {e}", exe.display()))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!(
            "{} {} exited with {}:\n{text}",
            exe.display(),
            args.join(" "),
            out.status
        ));
    }
    Ok(text)
}

/// Checks `ffmpeg <list_flag>` names every `required` component. Lines after
/// the `---` separator are `<flags> <name[,alias…]> [description]`; format
/// lists put a space inside the flags of devices (` D d lavfi`).
fn check_listed(ffmpeg: &Path, list_flag: &str, required: &[&str]) -> Result<(), String> {
    let out = capture(ffmpeg, &["-hide_banner", list_flag])?;
    let names: Vec<&str> = out
        .lines()
        .skip_while(|l| !l.trim_start().starts_with("---"))
        .skip(1)
        .filter_map(|l| l.split_whitespace().skip(1).find(|t| *t != "d"))
        .flat_map(|n| n.split(','))
        .collect();
    let missing: Vec<&&str> = required.iter().filter(|r| !names.contains(r)).collect();
    if !missing.is_empty() {
        return Err(format!("ffmpeg {list_flag} is missing {missing:?}"));
    }
    println!("[ok] {list_flag}: all {} required present", required.len());
    Ok(())
}

/// `input_i` from the last loudnorm JSON block in ffmpeg's stderr.
fn loudnorm_input_i(stderr: &str) -> Result<f64, String> {
    let start = stderr
        .rfind('{')
        .ok_or("no loudnorm JSON in ffmpeg output")?;
    let end = stderr[start..]
        .find('}')
        .ok_or("unterminated loudnorm JSON")?;
    let json: serde_json::Value = serde_json::from_str(&stderr[start..=start + end])
        .map_err(|e| format!("parsing loudnorm JSON: {e}"))?;
    let s = json["input_i"]
        .as_str()
        .ok_or("loudnorm JSON has no input_i")?;
    let v: f64 = s
        .trim()
        .parse()
        .map_err(|e| format!("input_i {s:?}: {e}"))?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(format!("input_i is not finite: {s}"))
    }
}

fn encode_round_trips(ffmpeg: &Path, ffprobe: &Path, tmp: &Path) -> Result<(), String> {
    for (file, enc, codec) in ENCODE_CASES {
        let out = tmp.join(file);
        let out_s = out.to_string_lossy();
        let mut args = vec![
            "-hide_banner",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
        ];
        args.extend_from_slice(enc);
        args.push(&out_s);
        capture(ffmpeg, &args)?;

        let probe = capture(
            ffprobe,
            &[
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                &out_s,
            ],
        )?;
        let json: serde_json::Value =
            serde_json::from_str(&probe).map_err(|e| format!("ffprobe JSON for {file}: {e}"))?;
        let got = json["streams"][0]["codec_name"].as_str().unwrap_or("?");
        if got != codec {
            return Err(format!(
                "{file}: ffprobe reports codec {got}, expected {codec}"
            ));
        }

        capture(
            ffmpeg,
            &[
                "-hide_banner",
                "-nostdin",
                "-i",
                &out_s,
                "-map",
                "0:a:0",
                "-af",
                "loudnorm=print_format=json",
                "-f",
                "null",
                "-",
            ],
        )
        .and_then(|o| loudnorm_input_i(&o))
        .map_err(|e| format!("{file}: decode + measure failed: {e}"))?;
    }
    println!(
        "[ok] round trip: {} formats encoded, probed and measured",
        ENCODE_CASES.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::loudnorm_input_i;

    #[test]
    fn parses_last_loudnorm_block() {
        let stderr = "noise {\n\"input_i\" : \"-1.0\"\n}\n[Parsed_loudnorm_1 @ 0x1]\n{\n\t\"input_i\" : \"-23.05\",\n\t\"input_tp\" : \"-20.00\"\n}\nsize=N/A";
        assert_eq!(loudnorm_input_i(stderr), Ok(-23.05));
    }

    #[test]
    fn rejects_missing_or_bad_input_i() {
        assert!(loudnorm_input_i("no json here").is_err());
        assert!(loudnorm_input_i("{\"input_i\" : \"-inf\"}").is_err());
        assert!(loudnorm_input_i("{\"output_i\" : \"-23\"}").is_err());
    }
}
