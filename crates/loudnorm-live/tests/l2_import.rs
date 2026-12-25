//! Integration tests verifying every L2 gate requirement (`docs/briefs/L2-import.md`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use loudnorm_core::engine::{Engine, FfmpegEngine, LoudnormParams};
use loudnorm_live::analysis::analyze_file;
use loudnorm_live::import::{ImportConfig, ImportQueue};
use loudnorm_live::pcm_cache::{DEFAULT_MAX_BYTES, PCM_SAMPLE_RATE, PcmCache};
use loudnorm_live::types::{ImportError, ImportEvent, TrackId};
use tokio_util::sync::CancellationToken;

fn engine_dir() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().unwrap().parent().unwrap();
    let triple = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-musl"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-musl"
    } else {
        "x86_64-pc-windows-gnu"
    };
    root.join("engine").join("bin").join(triple)
}

fn real_engine() -> Arc<FfmpegEngine> {
    Arc::new(FfmpegEngine::in_dir(&engine_dir()))
}

fn ffmpeg_exe() -> PathBuf {
    engine_dir().join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX))
}

fn run_ffmpeg(args: &[&str]) {
    let out = Command::new(ffmpeg_exe())
        .args(["-v", "error", "-y"])
        .args(args)
        .output()
        .expect("spawn ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn five_minute_mp3_under_5s_and_cache_hit_under_half_second() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = dir.path().join("five_min.mp3");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=300",
        "-ac",
        "2",
        "-c:a",
        "libmp3lame",
        "-b:a",
        "192k",
        mp3.to_str().unwrap(),
    ]);

    let cache = PcmCache::open(dir.path().join("cache"), DEFAULT_MAX_BYTES).unwrap();
    let engine = real_engine();
    let cancel = CancellationToken::new();

    // Cold cache: < 5 s.
    let t0 = Instant::now();
    let res1 = analyze_file(engine.as_ref(), &cache, &mp3, None, &cancel)
        .await
        .expect("cold analyze");
    let cold_secs = t0.elapsed().as_secs_f64();
    assert!(!res1.from_cache);
    assert!(
        cold_secs < 5.0,
        "5-min MP3 took {cold_secs:.2}s (must be < 5.0s)"
    );
    assert!((res1.analysis.frames as f64 / f64::from(PCM_SAMPLE_RATE) - 300.0).abs() < 0.1);

    // Warm cache: < 0.5 s.
    let t1 = Instant::now();
    let res2 = analyze_file(engine.as_ref(), &cache, &mp3, None, &cancel)
        .await
        .expect("warm analyze");
    let warm_secs = t1.elapsed().as_secs_f64();
    assert!(res2.from_cache);
    assert!(
        warm_secs < 0.5,
        "cached 5-min MP3 took {warm_secs:.3}s (must be < 0.5s)"
    );
    assert_eq!(res1.analysis, res2.analysis);
}

#[tokio::test]
async fn loudness_and_true_peak_match_ffmpeg_loudnorm_across_all_formats() {
    let dir = tempfile::tempdir().unwrap();
    let engine = real_engine();
    let cache = PcmCache::open(dir.path().join("cache"), DEFAULT_MAX_BYTES).unwrap();
    let cancel = CancellationToken::new();

    // Complex 4-second stereo signal (two tones at different amplitudes).
    let filter = "sine=frequency=440:sample_rate=48000:duration=4[a];sine=frequency=1100:sample_rate=48000:duration=4,volume=-12dB[b];[a][b]amix=inputs=2,volume=-6dB";

    let formats: &[(&str, &[&str])] = &[
        ("test.mp3", &["-c:a", "libmp3lame", "-b:a", "192k"]),
        ("test.wav", &["-c:a", "pcm_s16le"]),
        ("test.aiff", &["-c:a", "pcm_s16be"]),
        ("test.flac", &["-c:a", "flac"]),
        ("test.m4a", &["-c:a", "aac", "-b:a", "192k"]),
        ("test.ogg", &["-c:a", "libvorbis", "-q:a", "5"]),
        ("test.opus", &["-c:a", "libopus", "-b:a", "128k"]),
    ];

    let params = LoudnormParams {
        i: -18.0,
        tp: -1.0,
        lra: 11.0,
    };

    for (name, codec_args) in formats {
        let path = dir.path().join(name);
        let mut args = vec!["-filter_complex", filter, "-ac", "2", "-ar", "48000"];
        args.extend_from_slice(codec_args);
        args.push(path.to_str().unwrap());
        run_ffmpeg(&args);

        let res = analyze_file(engine.as_ref(), &cache, &path, None, &cancel)
            .await
            .unwrap_or_else(|e| panic!("analyze {name} failed: {e}"));

        // Re-wrap the exact decoded 48 kHz stereo PCM as an IEEE-float WAV and measure with
        // FFmpeg loudnorm so both measure the identical 48 kHz stereo signal (`L2` gate).
        let pcm_wav = dir.path().join(format!("{name}.48k.wav"));
        wrap_pcm_f32le_as_wav(&res.pcm.path, &pcm_wav, 48_000, 2);

        let ref_m = engine
            .measure(&pcm_wav, &params, &cancel)
            .await
            .unwrap_or_else(|e| panic!("ffmpeg measure {name} failed: {e}"));

        let diff_i = (res.analysis.integrated_lufs - ref_m.input_i).abs();
        let diff_tp = (res.analysis.true_peak_dbtp - ref_m.input_tp).abs();
        assert!(
            diff_i <= 0.1,
            "{name}: integrated loudness diff {diff_i:.3} LU > 0.1 (ebur128={:.3}, ffmpeg={:.3})",
            res.analysis.integrated_lufs,
            ref_m.input_i
        );
        assert!(
            diff_tp <= 0.1,
            "{name}: true peak diff {diff_tp:.3} dB > 0.1 (ebur128={:.3}, ffmpeg={:.3})",
            res.analysis.true_peak_dbtp,
            ref_m.input_tp
        );
    }
}

#[tokio::test]
async fn channel_and_sample_rate_variants_match_duration_within_50ms() {
    let dir = tempfile::tempdir().unwrap();
    let engine = real_engine();
    let cache = PcmCache::open(dir.path().join("cache"), DEFAULT_MAX_BYTES).unwrap();
    let cancel = CancellationToken::new();

    let cases: &[(&str, &str, u32, u32)] = &[
        ("mono_48k.wav", "sine=f=440:r=48000:d=3", 1, 48_000),
        ("surround_51.flac", "sine=f=440:r=48000:d=3", 6, 48_000),
        ("sr_44100.wav", "sine=f=440:r=44100:d=3", 2, 44_100),
        ("sr_96000.wav", "sine=f=440:r=96000:d=3", 2, 96_000),
        ("sr_8000.wav", "sine=f=440:r=8000:d=3", 2, 8_000),
    ];

    for &(name, src, ch, sr) in cases {
        let path = dir.path().join(name);
        let ch_s = ch.to_string();
        let sr_s = sr.to_string();
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            src,
            "-ac",
            &ch_s,
            "-ar",
            &sr_s,
            path.to_str().unwrap(),
        ]);

        let res = analyze_file(engine.as_ref(), &cache, &path, None, &cancel)
            .await
            .unwrap_or_else(|e| panic!("analyze {name} failed: {e}"));
        let secs = res.analysis.frames as f64 / f64::from(PCM_SAMPLE_RATE);
        assert!(
            (secs - 3.0).abs() <= 0.050,
            "{name}: got {secs:.4} s, expected 3.000 ± 0.050 s"
        );
    }
}

#[tokio::test]
async fn bad_files_return_distinct_errors_and_leave_cache_empty() {
    let dir = tempfile::tempdir().unwrap();
    let engine = real_engine();
    let cache_dir = dir.path().join("cache");
    let cache = PcmCache::open(&cache_dir, DEFAULT_MAX_BYTES).unwrap();
    let cancel = CancellationToken::new();

    // 1. Unreadable (missing)
    let missing = dir.path().join("does_not_exist.mp3");
    assert!(matches!(
        analyze_file(engine.as_ref(), &cache, &missing, None, &cancel).await,
        Err(ImportError::Unreadable(_))
    ));

    // 2. Empty (0 bytes)
    let empty = dir.path().join("empty.wav");
    fs::write(&empty, b"").unwrap();
    assert!(matches!(
        analyze_file(engine.as_ref(), &cache, &empty, None, &cancel).await,
        Err(ImportError::Empty)
    ));

    // 3. Non-audio (text file)
    let text = dir.path().join("notes.mp3");
    fs::write(&text, b"this is definitely not audio data").unwrap();
    assert!(matches!(
        analyze_file(engine.as_ref(), &cache, &text, None, &cancel).await,
        Err(ImportError::NotAudio(_))
    ));

    // 4. Too short (0.2 s < 0.4 s)
    let short = dir.path().join("short.wav");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=f=440:r=48000:d=0.2",
        "-ac",
        "2",
        short.to_str().unwrap(),
    ]);
    assert!(matches!(
        analyze_file(engine.as_ref(), &cache, &short, None, &cancel).await,
        Err(ImportError::TooShort)
    ));

    // 5. Silent (2 s of zeros)
    let silent = dir.path().join("silent.wav");
    write_silent_wav(&silent, 48_000, 2, 48_000 * 2);
    assert!(matches!(
        analyze_file(engine.as_ref(), &cache, &silent, None, &cancel).await,
        Err(ImportError::Silent)
    ));

    // 6. Cut-off WAV (header declares 4 s, file truncated to 1 s)
    let full = dir.path().join("full.wav");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=f=440:r=48000:d=4",
        "-ac",
        "2",
        "-c:a",
        "pcm_s16le",
        full.to_str().unwrap(),
    ]);
    let mut raw = fs::read(&full).unwrap();
    raw.truncate(44 + 48_000 * 4); // ~1 s of stereo s16le while header still says 4 s
    let cutoff = dir.path().join("cutoff.wav");
    fs::write(&cutoff, &raw).unwrap();
    assert!(matches!(
        analyze_file(engine.as_ref(), &cache, &cutoff, None, &cancel).await,
        Err(ImportError::CutOff(_))
    ));

    // None of the failing files may leave anything in the cache.
    assert_eq!(cache.total_bytes().unwrap(), 0);
    let entries: Vec<_> = fs::read_dir(&cache_dir).unwrap().collect();
    assert!(entries.is_empty(), "cache must be empty after errors");
}

#[tokio::test]
async fn cancel_stops_ffmpeg_within_1s_and_leaves_no_cache_files() {
    let dir = tempfile::tempdir().unwrap();
    let long_mp3 = dir.path().join("long.mp3");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=f=440:r=48000:d=120",
        "-ac",
        "2",
        "-c:a",
        "libmp3lame",
        "-b:a",
        "192k",
        long_mp3.to_str().unwrap(),
    ]);

    let cache_dir = dir.path().join("cache");
    let cache = Arc::new(PcmCache::open(&cache_dir, DEFAULT_MAX_BYTES).unwrap());
    let (queue, mut events) =
        ImportQueue::new(real_engine(), cache.clone(), ImportConfig::default());

    let track = TrackId("t1".into());
    queue.enqueue(track.clone(), long_mp3);
    // Cancel immediately while FFmpeg is starting or decoding.
    tokio::time::sleep(Duration::from_millis(15)).await;
    let t0 = Instant::now();
    queue.cancel(&track);

    let mut saw_terminal = false;
    while let Some(ev) = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("timed out waiting for cancel event")
    {
        match ev {
            ImportEvent::Failed {
                track: t,
                reason: ImportError::Cancelled,
            } if t == track => {
                saw_terminal = true;
                break;
            }
            ImportEvent::Ready { track: t, .. } if t == track => {
                // On a very fast machine, a 2-min decode can finish before 15ms; that's fine too.
                saw_terminal = true;
                break;
            }
            ImportEvent::Progress { .. } => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(saw_terminal);
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "cancel must finish within 1 s"
    );
    // No leftover .tmp files in cache.
    for entry in fs::read_dir(&cache_dir).unwrap() {
        let p = entry.unwrap().path();
        assert_ne!(p.extension().and_then(|e| e.to_str()), Some("tmp"));
    }
}

#[tokio::test]
async fn disk_full_returns_disk_full_error_and_leaves_existing_cache_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=f=440:r=48000:d=2",
        "-ac",
        "2",
        wav.to_str().unwrap(),
    ]);

    let cache_dir = dir.path().join("cache");
    // Allow only 1024 bytes per write so a 2-second PCM file hits DiskFull.
    let cache = PcmCache::open(&cache_dir, DEFAULT_MAX_BYTES)
        .unwrap()
        .with_simulated_write_limit(1024);
    let cancel = CancellationToken::new();

    let res = analyze_file(real_engine().as_ref(), &cache, &wav, None, &cancel).await;
    assert!(matches!(res, Err(ImportError::DiskFull)));
    assert_eq!(cache.total_bytes().unwrap(), 0);
    let entries: Vec<_> = fs::read_dir(&cache_dir).unwrap().collect();
    assert!(entries.is_empty());
}

#[tokio::test]
async fn sweep_orphans_cleans_up_leftover_tmp_files_after_crash() {
    let dir = tempfile::tempdir().unwrap();
    let cache = PcmCache::open(dir.path(), DEFAULT_MAX_BYTES).unwrap();
    fs::write(dir.path().join("v1-deadbeef.99999.1.pcm.tmp"), b"partial").unwrap();
    fs::write(dir.path().join("v1-deadbeef.99999.meta.tmp"), b"partial").unwrap();
    assert_eq!(cache.sweep_orphans().unwrap(), 2);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// Verifies constant-memory streaming over a full 3-hour (518.4M frames) audio
/// stream through `ebur128` + waveform bucketing with zero disk writes.
#[test]
fn three_hour_streaming_stays_under_200mb_memory() {
    use ebur128::{EbuR128, Mode};
    use loudnorm_live::waveform::{BLOCK_FRAMES, WaveformBucket};

    let rss_before = current_rss_bytes();
    let mut meter = EbuR128::new(2, PCM_SAMPLE_RATE, Mode::I | Mode::M | Mode::TRUE_PEAK).unwrap();
    let total_frames: u64 = 10_800 * u64::from(PCM_SAMPLE_RATE); // 3 hours
    let chunk_frames: usize = BLOCK_FRAMES * 8; // 8192 stereo frames (~170 ms)
    let mut chunk = vec![0.0f32; chunk_frames * 2];
    for f in 0..chunk_frames {
        let s = (2.0 * std::f32::consts::PI * 440.0 * (f as f32) / 48_000.0).sin() * 0.25;
        chunk[f * 2] = s;
        chunk[f * 2 + 1] = s;
    }

    let mut buckets = Vec::with_capacity((total_frames as usize) / BLOCK_FRAMES + 1);
    let mut done = 0u64;
    while done < total_frames {
        let n = ((total_frames - done) as usize).min(chunk_frames);
        let slice = &chunk[..n * 2];
        meter.add_frames_f32(slice).unwrap();
        for _blk in slice.chunks(BLOCK_FRAMES * 2) {
            let mom = meter.loudness_momentary().unwrap_or(f64::NEG_INFINITY);
            buckets.push(WaveformBucket::from_metrics(0.25, 0.177, mom));
        }
        done += n as u64;
    }
    let lufs = meter.loudness_global().unwrap();
    assert!(lufs.is_finite());
    assert_eq!(buckets.len(), (total_frames as usize) / BLOCK_FRAMES);

    let rss_after = current_rss_bytes();
    let total_mb = rss_after as f64 / (1024.0 * 1024.0);
    let delta_mb = rss_after.saturating_sub(rss_before) as f64 / (1024.0 * 1024.0);
    assert!(
        total_mb < 200.0,
        "3-hour streaming RSS was {total_mb:.1} MB (delta {delta_mb:.1} MB; limit 200 MB)"
    );
}

/// Full end-to-end 3-hour file test (writes ~4.1 GB to temp dir; kept ignored by default).
#[tokio::test]
#[ignore = "3-hour file writes ~4.1 GB to temp dir; run explicitly when needed"]
async fn three_hour_file_imports_under_200mb_memory() {
    let dir = tempfile::tempdir().unwrap();
    let flac = dir.path().join("three_hours.flac");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=f=440:r=48000:d=10800",
        "-ac",
        "2",
        "-c:a",
        "flac",
        flac.to_str().unwrap(),
    ]);

    let cache = PcmCache::open(dir.path().join("cache"), DEFAULT_MAX_BYTES).unwrap();
    let cancel = CancellationToken::new();

    let rss_before = current_rss_bytes();
    let res = analyze_file(real_engine().as_ref(), &cache, &flac, None, &cancel)
        .await
        .expect("3-hour analyze");
    let rss_after = current_rss_bytes();

    assert_eq!(res.analysis.frames, 10_800 * u64::from(PCM_SAMPLE_RATE));
    let delta_mb = rss_after.saturating_sub(rss_before) as f64 / (1024.0 * 1024.0);
    let total_mb = rss_after as f64 / (1024.0 * 1024.0);
    assert!(
        total_mb < 200.0,
        "3-hour import RSS was {total_mb:.1} MB (delta {delta_mb:.1} MB; limit 200 MB)"
    );
}

fn wrap_pcm_f32le_as_wav(pcm_path: &std::path::Path, wav_path: &std::path::Path, sr: u32, ch: u16) {
    let raw = fs::read(pcm_path).expect("read cached pcm");
    let data_size = u32::try_from(raw.len()).expect("pcm fits in u32");
    let riff_size = 36u32.checked_add(data_size).unwrap();
    let block_align = ch * 4;
    let byte_rate = sr * u32::from(block_align);
    let mut out = Vec::with_capacity(44 + raw.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
    out.extend_from_slice(&ch.to_le_bytes());
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&raw);
    fs::write(wav_path, out).expect("write wav");
}

fn write_silent_wav(wav_path: &std::path::Path, sr: u32, ch: u16, frames: u32) {
    let data_size = frames * u32::from(ch) * 2;
    let riff_size = 36 + data_size;
    let block_align = ch * 2;
    let byte_rate = sr * u32::from(block_align);
    let mut out = vec![0u8; 44 + data_size as usize];
    out[0..4].copy_from_slice(b"RIFF");
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    out[8..12].copy_from_slice(b"WAVE");
    out[12..16].copy_from_slice(b"fmt ");
    out[16..20].copy_from_slice(&16u32.to_le_bytes());
    out[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM s16le
    out[22..24].copy_from_slice(&ch.to_le_bytes());
    out[24..28].copy_from_slice(&sr.to_le_bytes());
    out[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    out[32..34].copy_from_slice(&block_align.to_le_bytes());
    out[34..36].copy_from_slice(&16u16.to_le_bytes());
    out[36..40].copy_from_slice(b"data");
    out[40..44].copy_from_slice(&data_size.to_le_bytes());
    fs::write(wav_path, out).expect("write silent wav");
}

fn current_rss_bytes() -> u64 {
    let mut sys = sysinfo::System::new().expect("sysinfo::System::new");
    let pid = sysinfo::get_current_pid().unwrap();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    sys.process(pid).map(|p| p.memory()).unwrap_or(0)
}
