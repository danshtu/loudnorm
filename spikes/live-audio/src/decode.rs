use anyhow::{Context, Result, bail};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

pub const CACHE_SAMPLE_RATE: u32 = 48_000;
pub const CACHE_CHANNELS: usize = 2;
/// 2 seconds of 48 kHz stereo f32 kept in memory for instant launch (03 §3.2).
pub const HEAD_FRAMES: usize = (CACHE_SAMPLE_RATE as usize) * 2;
pub const HEAD_SAMPLES: usize = HEAD_FRAMES * CACHE_CHANNELS;

#[derive(Clone)]
pub struct DecodedTrack {
    pub name: String,
    #[allow(dead_code)]
    pub source_path: PathBuf,
    pub pcm_path: PathBuf,
    pub total_frames: usize,
    /// First up to 2 seconds of interleaved 48 kHz stereo f32.
    pub head_samples: Arc<Vec<f32>>,
}

/// Locate the bundled FFmpeg binary for this platform.
pub fn find_bundled_ffmpeg() -> Result<PathBuf> {
    if let Ok(env_path) = std::env::var("FFMPEG_PATH") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Ok(p);
        }
    }

    let triple = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-musl"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-musl"
    } else {
        "unknown"
    };

    let rel = PathBuf::from("engine")
        .join("bin")
        .join(triple)
        .join("ffmpeg");

    // Walk up from current dir and executable dir.
    let mut bases = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        bases.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            bases.push(dir.to_path_buf());
        }
    }
    for base in bases {
        let mut cur = base.as_path();
        loop {
            let cand = cur.join(&rel);
            if cand.is_file() {
                return Ok(cand);
            }
            match cur.parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
    }

    bail!(
        "could not find bundled ffmpeg at {} (set FFMPEG_PATH to override)",
        rel.display()
    )
}

/// Decode an audio file via bundled FFmpeg into a 48 kHz stereo f32le PCM cache file on disk,
/// returning a `DecodedTrack` with the first 2 seconds preloaded in memory.
pub fn decode_to_cache(
    ffmpeg: &Path,
    input: &Path,
    cache_dir: &Path,
    cache_name: &str,
) -> Result<(DecodedTrack, f64)> {
    fs::create_dir_all(cache_dir).context("create pcm cache dir")?;
    let pcm_path = cache_dir.join(format!("{cache_name}.f32le"));
    let tmp_path = cache_dir.join(format!("{cache_name}.f32le.tmp"));

    let t0 = Instant::now();
    let mut child = Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-nostdin",
            "-i",
        ])
        .arg(input)
        .args([
            "-map",
            "0:a:0",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-c:a",
            "pcm_f32le",
            "-f",
            "wav",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawn ffmpeg for {}", input.display()))?;

    let mut stdout = child.stdout.take().context("ffmpeg stdout")?;

    // Parse RIFF WAV header from pipe (size may be 0xFFFFFFFF; data chunk is not always at byte 44).
    skip_wav_header_to_data(&mut stdout)
        .with_context(|| format!("parse WAV pipe header for {}", input.display()))?;

    let mut out_file = BufWriter::with_capacity(
        256 * 1024,
        File::create(&tmp_path).context("create temp pcm file")?,
    );
    let mut head_samples = Vec::with_capacity(HEAD_SAMPLES);
    let mut total_bytes: u64 = 0;

    let mut buf = vec![0u8; 64 * 1024];
    let mut carry = [0u8; 4];
    let mut carry_len = 0usize;

    loop {
        let n = stdout.read(&mut buf).context("read ffmpeg stdout")?;
        if n == 0 {
            break;
        }
        out_file.write_all(&buf[..n]).context("write pcm cache")?;
        total_bytes += n as u64;

        if head_samples.len() < HEAD_SAMPLES {
            let mut slice = &buf[..n];
            if carry_len > 0 {
                let need = 4 - carry_len;
                if slice.len() >= need {
                    carry[carry_len..4].copy_from_slice(&slice[..need]);
                    head_samples.push(f32::from_le_bytes(carry));
                    carry_len = 0;
                    slice = &slice[need..];
                } else {
                    carry[carry_len..carry_len + slice.len()].copy_from_slice(slice);
                    carry_len += slice.len();
                    slice = &[];
                }
            }
            let chunks = slice.chunks_exact(4);
            let rem = chunks.remainder();
            for c in chunks {
                if head_samples.len() >= HEAD_SAMPLES {
                    break;
                }
                head_samples.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            }
            if head_samples.len() < HEAD_SAMPLES && !rem.is_empty() {
                carry[..rem.len()].copy_from_slice(rem);
                carry_len = rem.len();
            }
        }
    }

    out_file.flush().context("flush pcm cache")?;
    drop(out_file);

    let output = child.wait_with_output().context("wait for ffmpeg")?;
    if !output.status.success() {
        let _ = fs::remove_file(&tmp_path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "ffmpeg failed for {} ({}): {}",
            input.display(),
            output.status,
            stderr.trim()
        );
    }

    fs::rename(&tmp_path, &pcm_path).context("rename pcm cache file")?;

    let total_samples = (total_bytes / 4) as usize;
    let total_frames = total_samples / CACHE_CHANNELS;
    let elapsed_secs = t0.elapsed().as_secs_f64();

    let name = input
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| input.display().to_string());

    Ok((
        DecodedTrack {
            name,
            source_path: input.to_path_buf(),
            pcm_path,
            total_frames,
            head_samples: Arc::new(head_samples),
        },
        elapsed_secs,
    ))
}

/// Decode an audio file via bundled FFmpeg and drain all PCM frames through memory without
/// writing to disk. Used by `soak` background workers to stress CPU/pipe decoding with zero SSD wear.
pub fn decode_to_sink(ffmpeg: &Path, input: &Path) -> Result<(usize, f64)> {
    let t0 = Instant::now();
    let mut child = Command::new(ffmpeg)
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(input)
        .args([
            "-map",
            "0:a:0",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-c:a",
            "pcm_f32le",
            "-f",
            "wav",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawn ffmpeg for {}", input.display()))?;

    let mut stdout = child.stdout.take().context("ffmpeg stdout")?;
    skip_wav_header_to_data(&mut stdout)
        .with_context(|| format!("parse WAV pipe header for {}", input.display()))?;

    let mut total_bytes: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = stdout.read(&mut buf).context("read ffmpeg stdout")?;
        if n == 0 {
            break;
        }
        total_bytes += n as u64;
    }

    let output = child.wait_with_output().context("wait for ffmpeg")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "ffmpeg failed for {} ({}): {}",
            input.display(),
            output.status,
            stderr.trim()
        );
    }

    let total_frames = ((total_bytes / 4) as usize) / CACHE_CHANNELS;
    Ok((total_frames, t0.elapsed().as_secs_f64()))
}

fn skip_wav_header_to_data<R: Read>(r: &mut R) -> Result<()> {
    let mut riff = [0u8; 12];
    r.read_exact(&mut riff).context("read RIFF header")?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        bail!("not a RIFF/WAVE stream");
    }
    loop {
        let mut hdr = [0u8; 8];
        r.read_exact(&mut hdr).context("read WAV chunk header")?;
        let id = &hdr[0..4];
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        if id == b"data" {
            return Ok(());
        }
        // Skip chunk payload (padded to even byte boundary per RIFF spec).
        let skip = (size as u64) + ((size as u64) & 1);
        let mut remaining = skip;
        let mut discard = [0u8; 4096];
        while remaining > 0 {
            let to_read = (remaining as usize).min(discard.len());
            r.read_exact(&mut discard[..to_read])
                .context("skip WAV chunk body")?;
            remaining -= to_read as u64;
        }
    }
}
