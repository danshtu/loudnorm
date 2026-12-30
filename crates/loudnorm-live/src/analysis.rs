//! Single-pass audio analysis (`03` §4.1, `L2` brief):
//! decodes once through [`Engine::decode`] to 48 kHz stereo f32le WAV on stdout,
//! simultaneously writing the PCM cache, measuring EBU R128 integrated loudness
//! and true peak via `ebur128`, and building the 1024-frame waveform overview.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use ebur128::{EbuR128, Mode};
use loudnorm_core::engine::declared::declared_duration;
use loudnorm_core::engine::{Engine, EngineError};
use sha2::{Digest, Sha256 as Sha256Hasher};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::pcm_cache::{CacheError, PCM_CHANNELS, PCM_SAMPLE_RATE, PcmCache};
use crate::types::{Analysis, ImportError, PcmRef, Sha256};
use crate::waveform::{BLOCK_FRAMES, Waveform, WaveformBucket};

/// One EBU R128 gating block (0.4 s at 48 kHz = 19,200 frames, D-31).
const MIN_MEASURABLE_FRAMES: u64 = 19_200;
/// Tolerance for comparing decoded duration against a file's declared header length (D-46).
const CUTOFF_TOLERANCE_SECS: f64 = 0.5;
/// Progress updates are throttled to at most once every 100 ms.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Complete result of analyzing one audio file.
#[derive(Debug, Clone)]
pub struct AnalyzeResult {
    pub analysis: Analysis,
    pub pcm: PcmRef,
    pub waveform: Waveform,
    /// `true` when served directly from [`PcmCache`] without invoking FFmpeg.
    pub from_cache: bool,
}

/// Analyzes `input` in one pass (or returns immediately from `cache` on a hit).
pub async fn analyze_file(
    engine: &dyn Engine,
    cache: &PcmCache,
    input: &Path,
    progress: Option<mpsc::Sender<Option<f32>>>,
    cancel: &CancellationToken,
) -> Result<AnalyzeResult, ImportError> {
    if cancel.is_cancelled() {
        return Err(ImportError::Cancelled);
    }

    // 1. Basic file checks: readable & non-empty.
    let meta = fs::metadata(input).map_err(|e| ImportError::Unreadable(e.to_string()))?;
    if !meta.is_file() {
        return Err(ImportError::Unreadable("not a regular file".into()));
    }
    if meta.len() == 0 {
        return Err(ImportError::Empty);
    }

    // 2. Stream-hash source file (off the async runtime) for cache lookup.
    let input_buf = input.to_path_buf();
    let cancel_hash = cancel.clone();
    let sha = tokio::task::spawn_blocking(move || hash_file(&input_buf, &cancel_hash))
        .await
        .map_err(|e| ImportError::Other(e.to_string()))??;

    // 3. Cache hit: instant return (< 0.5 s gate).
    if let Some(hit) = cache.get(&sha) {
        if let Some(tx) = &progress {
            let _ = tx.try_send(Some(1.0));
        }
        return Ok(AnalyzeResult {
            analysis: hit.analysis,
            pcm: hit.pcm,
            waveform: hit.waveform,
            from_cache: true,
        });
    }

    // 4. Probe the file to reject non-audio inputs and learn expected/declared duration.
    let probe = match engine.probe(input).await {
        Ok(p) => p,
        Err(EngineError::Failed { stderr_tail, .. }) => {
            return Err(ImportError::NotAudio(short_reason(&stderr_tail)));
        }
        Err(EngineError::Parse { stderr_tail, .. }) => {
            return Err(ImportError::NotAudio(short_reason(&stderr_tail)));
        }
        Err(EngineError::Cancelled) => return Err(ImportError::Cancelled),
        Err(e) => return Err(ImportError::Other(e.to_string())),
    };
    if !probe.has_audio {
        return Err(ImportError::NotAudio("no audio stream found".into()));
    }
    let expected_secs = probe.duration.filter(|d| d.is_finite() && *d > 0.0);
    let declared_secs = declared_duration(input, &probe);

    if cancel.is_cancelled() {
        return Err(ImportError::Cancelled);
    }

    // 5. Start streaming FFmpeg decode (48 kHz stereo f32le WAV on stdout).
    let handle = engine.decode(input, cancel).await.map_err(map_engine_err)?;
    let (mut stdout, waiter) = handle.into_parts();

    // Walk RIFF/WAVE header chunks to find `data` (never assume 44 bytes).
    if let Err(e) = skip_wav_header(&mut stdout, cancel).await {
        let outcome = waiter.kill_and_wait().await;
        if matches!(e, HeaderError::Cancelled) || matches!(outcome, Err(EngineError::Cancelled)) {
            return Err(ImportError::Cancelled);
        }
        if let Err(EngineError::Failed { stderr_tail, .. }) = outcome {
            return Err(ImportError::NotAudio(short_reason(&stderr_tail)));
        }
        return Err(ImportError::NotAudio(e.to_string()));
    }

    // 6. Stream PCM once into cache writer + ebur128 + waveform builder.
    let mut cache_writer = match cache.begin_write(sha) {
        Ok(w) => w,
        Err(CacheError::DiskFull) => {
            let _ = waiter.kill_and_wait().await;
            return Err(ImportError::DiskFull);
        }
        Err(CacheError::Io(e)) => {
            let _ = waiter.kill_and_wait().await;
            return Err(ImportError::Other(e.to_string()));
        }
    };

    let mut meter = EbuR128::new(
        u32::from(PCM_CHANNELS),
        PCM_SAMPLE_RATE,
        Mode::I | Mode::M | Mode::TRUE_PEAK,
    )
    .map_err(|e| ImportError::Other(format!("ebur128 init: {e:?}")))?;

    let mut buckets: Vec<WaveformBucket> = Vec::new();
    let mut block_frames_acc: usize = 0;
    let mut block_peak: f32 = 0.0;
    let mut block_sq_sum: f64 = 0.0;

    let mut total_frames: u64 = 0;
    let mut read_buf = vec![0u8; 64 * 1024];
    let mut carry = [0u8; 8]; // 1 stereo f32 frame = 8 bytes
    let mut carry_len = 0usize;
    let mut f32_buf: Vec<f32> = Vec::with_capacity(16 * 1024);
    let mut last_progress = Instant::now() - PROGRESS_INTERVAL;

    loop {
        let n = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                drop(cache_writer);
                let _ = waiter.kill_and_wait().await;
                return Err(ImportError::Cancelled);
            }
            res = stdout.read(&mut read_buf) => {
                match res {
                    Ok(n) => n,
                    Err(e) => {
                        drop(cache_writer);
                        let _ = waiter.kill_and_wait().await;
                        return Err(ImportError::Other(format!("decode pipe read: {e}")));
                    }
                }
            }
        };
        if n == 0 {
            break;
        }

        // Align to complete 8-byte stereo f32 frames.
        f32_buf.clear();
        let mut slice = &read_buf[..n];
        let mut aligned_bytes_start = 0usize;

        if carry_len > 0 {
            let need = 8 - carry_len;
            if slice.len() < need {
                carry[carry_len..carry_len + slice.len()].copy_from_slice(slice);
                carry_len += slice.len();
                continue;
            }
            carry[carry_len..8].copy_from_slice(&slice[..need]);
            if let Err(e) = cache_writer.write_all(&carry) {
                drop(cache_writer);
                let _ = waiter.kill_and_wait().await;
                return Err(map_cache_err(e));
            }
            push_frame_f32(&carry, &mut f32_buf);
            carry_len = 0;
            aligned_bytes_start = need;
            slice = &slice[need..];
        }

        let full_bytes = (slice.len() / 8) * 8;
        if full_bytes > 0 {
            let full_slice = &read_buf[aligned_bytes_start..aligned_bytes_start + full_bytes];
            if let Err(e) = cache_writer.write_all(full_slice) {
                drop(cache_writer);
                let _ = waiter.kill_and_wait().await;
                return Err(map_cache_err(e));
            }
            for frame_bytes in full_slice.as_chunks::<8>().0 {
                push_frame_f32(frame_bytes, &mut f32_buf);
            }
        }
        let rem = &slice[full_bytes..];
        if !rem.is_empty() {
            carry[..rem.len()].copy_from_slice(rem);
            carry_len = rem.len();
        }

        if f32_buf.is_empty() {
            continue;
        }

        meter
            .add_frames_f32(&f32_buf)
            .map_err(|e| ImportError::Other(format!("ebur128 feed: {e:?}")))?;

        let chunk_frames = f32_buf.len() / 2;
        total_frames += chunk_frames as u64;

        for pair in f32_buf.as_chunks::<2>().0 {
            let l = pair[0];
            let r = pair[1];
            let p = l.abs().max(r.abs());
            if p > block_peak {
                block_peak = p;
            }
            block_sq_sum += f64::from(l) * f64::from(l) + f64::from(r) * f64::from(r);
            block_frames_acc += 1;

            if block_frames_acc == BLOCK_FRAMES {
                let rms = (block_sq_sum / ((BLOCK_FRAMES * 2) as f64)).sqrt() as f32;
                let mom = meter.loudness_momentary().unwrap_or(f64::NEG_INFINITY);
                buckets.push(WaveformBucket::from_metrics(block_peak, rms, mom));
                block_frames_acc = 0;
                block_peak = 0.0;
                block_sq_sum = 0.0;
            }
        }

        if let Some(tx) = &progress
            && last_progress.elapsed() >= PROGRESS_INTERVAL
        {
            last_progress = Instant::now();
            let frac = expected_secs.map(|dur| {
                let cur = (total_frames as f64) / f64::from(PCM_SAMPLE_RATE);
                (cur / dur).clamp(0.0, 0.99) as f32
            });
            let _ = tx.try_send(frac);
        }
    }

    // Flush any trailing partial waveform block.
    if block_frames_acc > 0 {
        let rms = (block_sq_sum / ((block_frames_acc * 2) as f64)).sqrt() as f32;
        let mom = meter.loudness_momentary().unwrap_or(f64::NEG_INFINITY);
        buckets.push(WaveformBucket::from_metrics(block_peak, rms, mom));
    }

    // 7. Reap FFmpeg and inspect exit status + decoder errors.
    let outcome = match waiter.wait().await {
        Ok(o) => o,
        Err(EngineError::Cancelled) => {
            drop(cache_writer);
            return Err(ImportError::Cancelled);
        }
        Err(EngineError::Failed { stderr_tail, .. }) => {
            drop(cache_writer);
            if total_frames == 0 {
                return Err(ImportError::NotAudio(short_reason(&stderr_tail)));
            }
            return Err(ImportError::CutOff(short_reason(&stderr_tail)));
        }
        Err(e) => {
            drop(cache_writer);
            return Err(map_engine_err(e));
        }
    };

    // 8. Validate decoded audio (D-31, D-46).
    if total_frames == 0 {
        drop(cache_writer);
        return Err(ImportError::Empty);
    }
    if total_frames < MIN_MEASURABLE_FRAMES {
        drop(cache_writer);
        return Err(ImportError::TooShort);
    }

    let decoded_secs = (total_frames as f64) / f64::from(PCM_SAMPLE_RATE);
    if let Some(decl) = declared_secs
        && decoded_secs + CUTOFF_TOLERANCE_SECS < decl
    {
        drop(cache_writer);
        return Err(ImportError::CutOff(format!(
            "decoded {decoded_secs:.2} s but header declares {decl:.2} s"
        )));
    }

    let integrated_lufs = meter
        .loudness_global()
        .map_err(|e| ImportError::Other(format!("ebur128 global: {e:?}")))?;
    if !integrated_lufs.is_finite() {
        drop(cache_writer);
        return Err(ImportError::Silent);
    }

    let tp_l = meter.true_peak(0).unwrap_or(0.0);
    let tp_r = meter.true_peak(1).unwrap_or(0.0);
    let tp_lin = tp_l.max(tp_r);
    let true_peak_dbtp = if tp_lin > 0.0 {
        20.0 * tp_lin.log10()
    } else {
        f64::NEG_INFINITY
    };
    if !true_peak_dbtp.is_finite() {
        drop(cache_writer);
        return Err(ImportError::Silent);
    }

    // Trailing tag/padding junk after EOF (e.g. appended ID3/APEv2/padding on FLAC/MP3)
    // is not audio damage when the full declared duration decoded cleanly (`D-46`).
    let tail_only = outcome.decode_errors_tail_only
        && declared_secs
            .or(expected_secs)
            .is_some_and(|d| (decoded_secs - d).abs() <= 0.5);

    let analysis = Analysis {
        sha256: sha,
        frames: total_frames,
        integrated_lufs,
        true_peak_dbtp,
        damaged: outcome.decode_errors > 0 && !tail_only,
    };
    let waveform = Waveform {
        sample_rate: PCM_SAMPLE_RATE,
        block_frames: BLOCK_FRAMES as u32,
        total_frames,
        buckets,
    };

    // 9. Atomically commit PCM + waveform + metadata into cache.
    let pcm = cache_writer
        .commit(&analysis, &waveform)
        .map_err(map_cache_err)?;

    if let Some(tx) = &progress {
        let _ = tx.try_send(Some(1.0));
    }

    Ok(AnalyzeResult {
        analysis,
        pcm,
        waveform,
        from_cache: false,
    })
}

fn push_frame_f32(frame: &[u8], out: &mut Vec<f32>) {
    let l = f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
    let r = f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    out.push(l);
    out.push(r);
}

fn hash_file(path: &Path, cancel: &CancellationToken) -> Result<Sha256, ImportError> {
    let mut f = File::open(path).map_err(|e| ImportError::Unreadable(e.to_string()))?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(ImportError::Cancelled);
        }
        let n = f
            .read(&mut buf)
            .map_err(|e| ImportError::Unreadable(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    Ok(Sha256(digest))
}

#[derive(Debug, thiserror::Error)]
enum HeaderError {
    #[error("cancelled")]
    Cancelled,
    #[error("invalid WAV stream: {0}")]
    Invalid(&'static str),
    #[error("I/O error reading WAV header: {0}")]
    Io(#[from] io::Error),
}

async fn read_exact_cancel<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut [u8],
    cancel: &CancellationToken,
) -> Result<(), HeaderError> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(HeaderError::Cancelled),
            res = r.read(&mut buf[filled..]) => res?,
        };
        if n == 0 {
            return Err(HeaderError::Invalid("unexpected EOF in WAV header"));
        }
        filled += n;
    }
    Ok(())
}

/// Walks RIFF/WAVE chunks on a pipe until the `data` chunk payload begins.
/// Handles `0xFFFFFFFF` sizes and arbitrary metadata chunks before `data`.
async fn skip_wav_header<R: AsyncRead + Unpin>(
    r: &mut R,
    cancel: &CancellationToken,
) -> Result<(), HeaderError> {
    let mut riff = [0u8; 12];
    read_exact_cancel(r, &mut riff, cancel).await?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(HeaderError::Invalid("not a RIFF/WAVE stream"));
    }
    let mut discard = [0u8; 4096];
    for _ in 0..1024 {
        let mut hdr = [0u8; 8];
        read_exact_cancel(r, &mut hdr, cancel).await?;
        let id = &hdr[0..4];
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        if id == b"data" {
            return Ok(());
        }
        // Skip chunk payload (padded to even byte boundary per RIFF spec).
        let mut remaining = u64::from(size) + (u64::from(size) & 1);
        while remaining > 0 {
            let to_read = (remaining as usize).min(discard.len());
            read_exact_cancel(r, &mut discard[..to_read], cancel).await?;
            remaining -= to_read as u64;
        }
    }
    Err(HeaderError::Invalid("too many WAV chunks before data"))
}

fn map_engine_err(e: EngineError) -> ImportError {
    match e {
        EngineError::Cancelled => ImportError::Cancelled,
        EngineError::Silent => ImportError::Silent,
        EngineError::TooShort => ImportError::TooShort,
        EngineError::Failed { stderr_tail, .. } => ImportError::Other(short_reason(&stderr_tail)),
        other => ImportError::Other(other.to_string()),
    }
}

fn map_cache_err(e: CacheError) -> ImportError {
    match e {
        CacheError::DiskFull => ImportError::DiskFull,
        CacheError::Io(io_err) => ImportError::Other(io_err.to_string()),
    }
}

fn short_reason(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return "decode failed".into();
    }
    trimmed
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(trimmed)
        .trim()
        .to_owned()
}
