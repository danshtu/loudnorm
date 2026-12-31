//! Test audio, generated with the pinned ffmpeg.
//!
//! One implementation for both users: the engine tests call these helpers to
//! generate what they need into a temp dir, and `cargo xtask gen-fixtures`
//! includes this file (`#[path]`) to fill `fixtures/generated/`. Uses only
//! `std`, so xtask needs no extra dependencies.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Sample rate of every generated file.
pub const RATE: u32 = 48_000;

/// The EBU Tech 3341 reference tones: (file name, level of each channel in
/// dBFS, expected integrated loudness in LUFS). A stereo 1 kHz sine at
/// −23 dBFS per channel measures −23.0 LUFS.
pub const EBU_TONES: [(&str, f64, f64); 2] = [
    ("ebu3341-1k-stereo-23dbfs.wav", -23.0, -23.0),
    ("ebu3341-1k-stereo-33dbfs.wav", -33.0, -33.0),
];

/// Length of the reference tones, seconds.
pub const EBU_TONE_SECS: f64 = 20.0;

/// Pink noise in every input format the app supports: (file name, encoder
/// arguments, codec name ffprobe reports).
pub const PINK_FORMATS: [(&str, &[&str], &str); 7] = [
    ("pink.wav", &["-c:a", "pcm_s16le"], "pcm_s16le"),
    ("pink.flac", &["-c:a", "flac"], "flac"),
    ("pink.mp3", &["-c:a", "libmp3lame", "-b:a", "192k"], "mp3"),
    ("pink.m4a", &["-c:a", "aac", "-b:a", "160k"], "aac"),
    ("pink.ogg", &["-c:a", "libvorbis", "-q:a", "5"], "vorbis"),
    ("pink.opus", &["-c:a", "libopus", "-b:a", "128k"], "opus"),
    ("pink.wma", &["-c:a", "wmav2", "-b:a", "128k"], "wmav2"),
];

/// Length of the pink-noise files, seconds.
pub const PINK_SECS: f64 = 5.0;

/// `ffmpeg`'s `sine` source has a fixed amplitude of 1/8.
const SINE_AMPLITUDE: f64 = 0.125;

/// Upmixing mono to stereo (`aformat=channel_layouts=stereo`) puts the
/// signal in both channels at 1/√2 (−3.01 dB).
const MONO_TO_STEREO_GAIN: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// Runs ffmpeg with `-hide_banner -nostdin -y <args>`; on failure returns
/// its stderr.
fn run(ffmpeg: &Path, args: &[&OsStr]) -> Result<(), String> {
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"])
        .args(args)
        .output()
        .map_err(|e| format!("running {}: {e}", ffmpeg.display()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "ffmpeg {:?} failed ({}):\n{}",
            args,
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn os(s: &str) -> &OsStr {
    OsStr::new(s)
}

/// A stereo 48 kHz 1 kHz sine with an amplitude of `level_dbfs` in each
/// channel, as 24-bit WAV (EBU Tech 3341 test signal).
pub fn ebu_tone(ffmpeg: &Path, out: &Path, level_dbfs: f64, secs: f64) -> Result<(), String> {
    let gain = 10f64.powf(level_dbfs / 20.0) / (SINE_AMPLITUDE * MONO_TO_STEREO_GAIN);
    let src = format!("sine=frequency=1000:sample_rate={RATE}:duration={secs}");
    let filter = format!("volume={gain:.9},aformat=channel_layouts=stereo");
    run(
        ffmpeg,
        &[
            os("-f"),
            os("lavfi"),
            os("-i"),
            os(&src),
            os("-af"),
            os(&filter),
            os("-c:a"),
            os("pcm_s24le"),
            out.as_os_str(),
        ],
    )
}

/// Stereo 48 kHz pink noise (fixed seed), encoded with `codec_args`.
pub fn pink_noise(ffmpeg: &Path, out: &Path, secs: f64, codec_args: &[&str]) -> Result<(), String> {
    let src =
        format!("anoisesrc=color=pink:sample_rate={RATE}:amplitude=0.5:seed=3341:duration={secs}");
    let mut args = vec![
        os("-f"),
        os("lavfi"),
        os("-i"),
        os(&src),
        os("-af"),
        os("aformat=channel_layouts=stereo"),
    ];
    args.extend(codec_args.iter().map(|a| os(a)));
    args.push(out.as_os_str());
    run(ffmpeg, &args)
}

/// Digital silence: stereo 48 kHz 16-bit WAV.
pub fn silence(ffmpeg: &Path, out: &Path, secs: f64) -> Result<(), String> {
    let src = format!("sine=frequency=1000:sample_rate={RATE}:duration={secs}");
    run(
        ffmpeg,
        &[
            os("-f"),
            os("lavfi"),
            os("-i"),
            os(&src),
            os("-af"),
            os("volume=0,aformat=channel_layouts=stereo"),
            os("-c:a"),
            os("pcm_s16le"),
            out.as_os_str(),
        ],
    )
}

/// A long, small input for cancel tests: a mono 1 kHz sine as FLAC (sines
/// compress well, so ten minutes is a few MB).
pub fn long_tone(ffmpeg: &Path, out: &Path, secs: f64) -> Result<(), String> {
    let src = format!("sine=frequency=1000:sample_rate={RATE}:duration={secs}");
    run(
        ffmpeg,
        &[
            os("-f"),
            os("lavfi"),
            os("-i"),
            os(&src),
            os("-c:a"),
            os("flac"),
            out.as_os_str(),
        ],
    )
}

/// An empty file.
pub fn zero_byte(out: &Path) -> Result<(), String> {
    std::fs::write(out, b"").map_err(|e| format!("{}: {e}", out.display()))
}

/// The first half of an M4A whose index (`moov`) is at the end, so ffmpeg
/// cannot open it.
pub fn truncated(ffmpeg: &Path, out: &Path) -> Result<(), String> {
    let full = out.with_extension("full.m4a");
    pink_noise(ffmpeg, &full, PINK_SECS, &["-c:a", "aac", "-b:a", "160k"])?;
    let bytes = std::fs::read(&full).map_err(|e| format!("{}: {e}", full.display()))?;
    let _ = std::fs::remove_file(&full);
    std::fs::write(out, &bytes[..bytes.len() / 2]).map_err(|e| format!("{}: {e}", out.display()))
}

/// Everything `cargo xtask gen-fixtures` writes into `dir`. Returns the
/// files written.
pub fn generate_all(ffmpeg: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut written = Vec::new();
    for (name, level, _) in EBU_TONES {
        let p = dir.join(name);
        ebu_tone(ffmpeg, &p, level, EBU_TONE_SECS)?;
        written.push(p);
    }
    for (name, args, _) in PINK_FORMATS {
        let p = dir.join(name);
        pink_noise(ffmpeg, &p, PINK_SECS, args)?;
        written.push(p);
    }
    let p = dir.join("silence.wav");
    silence(ffmpeg, &p, PINK_SECS)?;
    written.push(p);
    let p = dir.join("zero-byte.wav");
    zero_byte(&p)?;
    written.push(p);
    let p = dir.join("truncated.m4a");
    truncated(ffmpeg, &p)?;
    written.push(p);
    Ok(written)
}

/// A quiet, peaky, speech-like signal: a pink-noise bed in 0.8 s "phrases"
/// with short loud white-noise clicks every 2.1 s. Its loudness is far
/// below its peaks (and loudnorm's own pass 2 goes dynamic on it), so
/// raising it to a target is limited by the true-peak ceiling.
pub fn speech_like(ffmpeg: &Path, out: &Path, secs: f64) -> Result<(), String> {
    let bed =
        format!("anoisesrc=color=pink:sample_rate={RATE}:amplitude=0.03:seed=7:duration={secs}");
    let clicks =
        format!("anoisesrc=color=white:sample_rate={RATE}:amplitude=0.7:seed=8:duration={secs}");
    let graph = "[0]volume='if(lt(mod(t,1.3),0.8),1,0.05)':eval=frame[a];\
                 [1]volume='if(lt(mod(t,2.1),0.02),1,0)':eval=frame[b];\
                 [a][b]amix=inputs=2:normalize=0,aformat=channel_layouts=stereo";
    run(
        ffmpeg,
        &[
            os("-f"),
            os("lavfi"),
            os("-i"),
            os(&bed),
            os("-f"),
            os("lavfi"),
            os("-i"),
            os(&clicks),
            os("-filter_complex"),
            os(graph),
            os("-c:a"),
            os("pcm_s16le"),
            out.as_os_str(),
        ],
    )
}

/// A valid FLAC (pink noise) whose Vorbis comment block holds about
/// `tag_bytes` of tags. Built by rewriting the FLAC metadata directly,
/// because command-line `-metadata` is limited by the OS argument length.
pub fn flac_with_big_tags(ffmpeg: &Path, out: &Path, tag_bytes: usize) -> Result<(), String> {
    let plain = out.with_extension("plain.flac");
    pink_noise(ffmpeg, &plain, PINK_SECS, &["-c:a", "flac"])?;
    let bytes = std::fs::read(&plain).map_err(|e| format!("{}: {e}", plain.display()))?;
    let _ = std::fs::remove_file(&plain);
    if !bytes.starts_with(b"fLaC") {
        return Err("ffmpeg did not write a FLAC stream".into());
    }

    // Metadata blocks: 1 bit "last", 7 bits type, 24 bits length, payload.
    let mut blocks: Vec<(u8, &[u8])> = Vec::new();
    let mut pos = 4;
    loop {
        let header = bytes.get(pos..pos + 4).ok_or("truncated FLAC metadata")?;
        let last = header[0] & 0x80 != 0;
        let kind = header[0] & 0x7f;
        let len = u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
        let payload = bytes
            .get(pos + 4..pos + 4 + len)
            .ok_or("truncated FLAC block")?;
        // Drop the existing Vorbis comment (4) and padding (1).
        if kind != 4 && kind != 1 {
            blocks.push((kind, payload));
        }
        pos += 4 + len;
        if last {
            break;
        }
    }
    let audio = &bytes[pos..];

    // Vorbis comment: little-endian lengths, vendor string, then comments.
    let value = "x".repeat(1000);
    let count = tag_bytes.div_ceil(1010).max(1);
    let mut comment = Vec::new();
    let vendor = b"loudnorm fixtures";
    comment.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    comment.extend_from_slice(vendor);
    comment.extend_from_slice(&(count as u32).to_le_bytes());
    for i in 0..count {
        let tag = format!("TAG{i:05}={value}");
        comment.extend_from_slice(&(tag.len() as u32).to_le_bytes());
        comment.extend_from_slice(tag.as_bytes());
    }
    if comment.len() >= 1 << 24 {
        return Err("tags too large for one FLAC block".into());
    }

    let mut file = b"fLaC".to_vec();
    let all: Vec<(u8, &[u8])> = blocks
        .into_iter()
        .chain(std::iter::once((4u8, comment.as_slice())))
        .collect();
    for (i, (kind, payload)) in all.iter().enumerate() {
        let last = if i + 1 == all.len() { 0x80 } else { 0 };
        let len = (payload.len() as u32).to_be_bytes();
        file.extend_from_slice(&[last | kind, len[1], len[2], len[3]]);
        file.extend_from_slice(payload);
    }
    file.extend_from_slice(audio);
    std::fs::write(out, file).map_err(|e| format!("{}: {e}", out.display()))
}
