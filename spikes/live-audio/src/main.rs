mod decode;
mod engine;
mod resample;
mod wav;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::terminal;
use decode::{DecodedTrack, decode_to_cache, decode_to_sink, find_bundled_ffmpeg};
use engine::{CbEventKind, OutputHandle, find_device, list_all_devices};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(name = "live-audio", about = "L1 hardware audio test spike for Loudnorm Live")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List every output device across every available backend.
    Devices,

    /// Interactive player: 1-9 launch (2s crossfade), c continue, p preview last, space pause, s stop, q quit.
    Play {
        #[arg(long)]
        main: String,
        #[arg(long)]
        preview: Option<String>,
        #[arg(long)]
        record: Option<PathBuf>,
        #[arg(long, default_value_t = -30.0, allow_hyphen_values = true)]
        gain_db: f32,
        #[arg(long)]
        buffer_frames: Option<u32>,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },

    /// Continuous playback while repeatedly decoding all files in a folder via bundled FFmpeg.
    Soak {
        #[arg(long)]
        main: String,
        #[arg(long, default_value_t = 60.0)]
        minutes: f64,
        #[arg(long)]
        import: PathBuf,
        #[arg(long, default_value_t = -36.0, allow_hyphen_values = true)]
        gain_db: f32,
        #[arg(long)]
        buffer_frames: Option<u32>,
        #[arg(long, default_value_t = 2)]
        workers: usize,
        /// Pause between background decodes per worker (ms) to avoid pegging CPU/thermals.
        #[arg(long, default_value_t = 250)]
        worker_delay_ms: u64,
    },

    /// Automated launch-latency benchmark (100+ launches).
    BenchLaunch {
        #[arg(long)]
        main: String,
        #[arg(long, default_value_t = 120)]
        count: usize,
        #[arg(long, default_value_t = 200)]
        interval_ms: u64,
        #[arg(long, default_value_t = -40.0, allow_hyphen_values = true)]
        gain_db: f32,
        #[arg(long)]
        buffer_frames: Option<u32>,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },

    /// Automated zero-gap Continue verification with --record.
    TestContinue {
        #[arg(long)]
        main: String,
        #[arg(long)]
        record: PathBuf,
        #[arg(long, default_value_t = -40.0, allow_hyphen_values = true)]
        gain_db: f32,
        #[arg(long)]
        buffer_frames: Option<u32>,
        half1: PathBuf,
        half2: PathBuf,
    },

    /// Automated dual-output test (main + preview simultaneously) with leak check on --record.
    TestDual {
        #[arg(long)]
        main: String,
        #[arg(long)]
        preview: String,
        #[arg(long)]
        record: PathBuf,
        #[arg(long, default_value_t = 4.0)]
        duration_secs: f64,
        #[arg(long, default_value_t = -40.0, allow_hyphen_values = true)]
        gain_db: f32,
        #[arg(long)]
        buffer_frames: Option<u32>,
        main_file: PathBuf,
        preview_file: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Devices => cmd_devices(),
        Cmd::Play {
            main,
            preview,
            record,
            gain_db,
            buffer_frames,
            files,
        } => cmd_play(&main, preview.as_deref(), record, gain_db, buffer_frames, &files),
        Cmd::Soak {
            main,
            minutes,
            import,
            gain_db,
            buffer_frames,
            workers,
            worker_delay_ms,
        } => cmd_soak(&main, minutes, &import, gain_db, buffer_frames, workers, worker_delay_ms),
        Cmd::BenchLaunch {
            main,
            count,
            interval_ms,
            gain_db,
            buffer_frames,
            files,
        } => cmd_bench_launch(&main, count, interval_ms, gain_db, buffer_frames, &files),
        Cmd::TestContinue {
            main,
            record,
            gain_db,
            buffer_frames,
            half1,
            half2,
        } => cmd_test_continue(&main, &record, gain_db, buffer_frames, &half1, &half2),
        Cmd::TestDual {
            main,
            preview,
            record,
            duration_secs,
            gain_db,
            buffer_frames,
            main_file,
            preview_file,
        } => cmd_test_dual(
            &main,
            &preview,
            &record,
            duration_secs,
            gain_db,
            buffer_frames,
            &main_file,
            &preview_file,
        ),
    }
}

fn cmd_devices() -> Result<()> {
    let list = list_all_devices();
    if list.is_empty() {
        println!("No output devices found.");
        return Ok(());
    }
    for d in list {
        let def = if d.is_default { " [DEFAULT]" } else { "" };
        println!("[{}] {}{}", d.host, d.name, def);
        println!("    id: {}", d.id);
        if let Some(err) = d.error {
            println!("    error: {err}");
        } else {
            println!(
                "    config: {} Hz, {} ch, {}, buffer: {}",
                d.sample_rate.unwrap_or(0),
                d.channels.unwrap_or(0),
                d.sample_format.as_deref().unwrap_or("?"),
                d.buffer_size_range.as_deref().unwrap_or("?"),
            );
        }
    }
    Ok(())
}

fn temp_cache_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("live-audio-cache-{tag}-{}", std::process::id()))
}

fn decode_files(files: &[PathBuf], cache_dir: &Path) -> Result<Vec<DecodedTrack>> {
    let ffmpeg = find_bundled_ffmpeg()?;
    eprintln!("Using bundled ffmpeg: {}", ffmpeg.display());
    let mut tracks = Vec::with_capacity(files.len());
    for (i, path) in files.iter().enumerate() {
        let (tr, secs) = decode_to_cache(&ffmpeg, path, cache_dir, &format!("track_{i}"))?;
        let dur_s = (tr.total_frames as f64) / 48_000.0;
        eprintln!(
            "  [{idx}] {name} ({dur_s:.2} s, decoded in {secs:.2} s)",
            idx = i + 1,
            name = tr.name
        );
        tracks.push(tr);
    }
    Ok(tracks)
}

fn cmd_play(
    main_spec: &str,
    preview_spec: Option<&str>,
    record: Option<PathBuf>,
    gain_db: f32,
    buffer_frames: Option<u32>,
    files: &[PathBuf],
) -> Result<()> {
    let cache_dir = temp_cache_dir("play");
    let tracks = decode_files(files, &cache_dir)?;

    let (_host, main_dev, main_id, main_name) = find_device(main_spec, None)?;
    let mut main_out = OutputHandle::open(
        &main_dev,
        main_id,
        main_name,
        gain_db,
        buffer_frames,
        record.clone(),
    )?;
    eprintln!(
        "Main output: {} ({} Hz, {} ch, gain {:.1} dB)",
        main_out.device_name, main_out.sample_rate, main_out.channels, gain_db
    );

    let mut prev_out = if let Some(pspec) = preview_spec {
        let (_ph, pdev, pid, pname) = find_device(pspec, None)?;
        if pid == main_out.device_id {
            bail!("main and preview must be two different devices");
        }
        let h = OutputHandle::open(&pdev, pid, pname, gain_db, buffer_frames, None)?;
        eprintln!(
            "Preview output: {} ({} Hz, {} ch, gain {:.1} dB)",
            h.device_name, h.sample_rate, h.channels, gain_db
        );
        Some(h)
    } else {
        None
    };

    eprintln!("Controls: 1-9 launch (2s crossfade) | c continue into next | p preview last | space pause | s stop | q quit");

    terminal::enable_raw_mode()?;
    let res = run_play_loop(&mut main_out, prev_out.as_mut(), &tracks);
    let _ = terminal::disable_raw_mode();

    eprintln!(
        "\nUnderruns (main): {}, callbacks: {}",
        main_out.underruns.load(Ordering::Relaxed),
        main_out.callbacks.load(Ordering::Relaxed)
    );
    if let Some(frames) = main_out.finish_recording()? {
        eprintln!("Recorded {frames} stereo frames.");
    }
    let _ = fs::remove_dir_all(&cache_dir);
    res
}

fn run_play_loop(
    main_out: &mut OutputHandle,
    mut prev_out: Option<&mut OutputHandle>,
    tracks: &[DecodedTrack],
) -> Result<()> {
    let mut continue_armed = false;
    loop {
        main_out.poll_cleanup();
        for m in main_out.drain_metrics() {
            print!(
                "\r\n[launch] track {} | trigger->cb: {:.2} ms | cb->dac: {:.2} ms | total: {:.2} ms\r\n",
                m.track_idx + 1,
                m.trigger_to_cb_us as f64 / 1000.0,
                m.cb_to_dac_us as f64 / 1000.0,
                m.total_us as f64 / 1000.0
            );
        }
        for ev in main_out.drain_events() {
            match ev.kind {
                CbEventKind::Continued => {
                    continue_armed = false;
                    print!("\r\n[continued] now playing track {}\r\n", ev.track_idx + 1);
                }
                CbEventKind::Ended => {
                    continue_armed = false;
                    print!("\r\n[ended] track {}\r\n", ev.track_idx + 1);
                }
            }
        }
        if let Some(p) = prev_out.as_deref_mut() {
            p.poll_cleanup();
            let _ = p.drain_metrics();
            let _ = p.drain_events();
        }

        if event::poll(Duration::from_millis(20))? {
            if let Event::Key(k) = event::read()? {
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                let pressed_at = Instant::now();
                match k.code {
                    KeyCode::Char('q') | KeyCode::Char('Q') => break,
                    KeyCode::Char(c @ '1'..='9') => {
                        let idx = (c as usize) - ('1' as usize);
                        if idx < tracks.len() {
                            continue_armed = false;
                            main_out.launch(idx, &tracks[idx], pressed_at, 2.0, 5.0)?;
                            print!("\r\n[key {c}] launching {}\r\n", tracks[idx].name);
                        }
                    }
                    KeyCode::Char('c') | KeyCode::Char('C') => {
                        if let Some(cur) = main_out.active_track() {
                            if cur + 1 < tracks.len() {
                                continue_armed = !continue_armed;
                                if continue_armed {
                                    main_out.set_follower(Some((cur + 1, &tracks[cur + 1])))?;
                                    print!(
                                        "\r\n[continue ON] track {} -> track {} ({})\r\n",
                                        cur + 1,
                                        cur + 2,
                                        tracks[cur + 1].name
                                    );
                                } else {
                                    main_out.set_follower(None)?;
                                    print!("\r\n[continue OFF]\r\n");
                                }
                            } else {
                                print!("\r\n[continue] no next track after {}\r\n", cur + 1);
                            }
                        } else {
                            print!("\r\n[continue] nothing playing\r\n");
                        }
                    }
                    KeyCode::Char('p') | KeyCode::Char('P') => {
                        if let Some(p) = prev_out.as_deref_mut() {
                            let last = tracks.len() - 1;
                            p.launch(last, &tracks[last], pressed_at, 0.05, 5.0)?;
                            print!("\r\n[preview] playing {}\r\n", tracks[last].name);
                        } else {
                            print!("\r\n[preview] no preview output configured\r\n");
                        }
                    }
                    KeyCode::Char(' ') => {
                        main_out.toggle_pause()?;
                        print!("\r\n[pause/resume]\r\n");
                    }
                    KeyCode::Char('s') | KeyCode::Char('S') => {
                        continue_armed = false;
                        main_out.stop()?;
                        if let Some(p) = prev_out.as_deref_mut() {
                            p.stop()?;
                        }
                        print!("\r\n[stop]\r\n");
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn cmd_bench_launch(
    main_spec: &str,
    count: usize,
    interval_ms: u64,
    gain_db: f32,
    buffer_frames: Option<u32>,
    files: &[PathBuf],
) -> Result<()> {
    let cache_dir = temp_cache_dir("bench");
    let tracks = decode_files(files, &cache_dir)?;

    let (_host, main_dev, main_id, main_name) = find_device(main_spec, None)?;
    let mut main_out = OutputHandle::open(
        &main_dev,
        main_id,
        main_name,
        gain_db,
        buffer_frames,
        None,
    )?;
    println!(
        "Bench launch on '{}' ({} Hz, {} ch, buffer={:?}, count={count}, interval={interval_ms}ms)",
        main_out.device_name, main_out.sample_rate, main_out.channels, buffer_frames
    );

    // Warm up stream callbacks.
    thread::sleep(Duration::from_millis(200));

    let mut metrics = Vec::with_capacity(count);
    for i in 0..count {
        let track_idx = i % tracks.len();
        let t0 = Instant::now();
        main_out.launch(track_idx, &tracks[track_idx], t0, 2.0, 5.0)?;
        let wait_deadline = Instant::now() + Duration::from_secs(2);
        let mut got = false;
        while Instant::now() < wait_deadline {
            let drained = main_out.drain_metrics();
            if !drained.is_empty() {
                metrics.extend(drained);
                got = true;
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        if !got {
            bail!("timed out waiting for launch metric on iteration {i}");
        }
        thread::sleep(Duration::from_millis(interval_ms));
    }

    main_out.stop()?;
    thread::sleep(Duration::from_millis(50));

    let mut totals: Vec<f64> = metrics.iter().map(|m| m.total_us as f64 / 1000.0).collect();
    let mut trig_cbs: Vec<f64> = metrics
        .iter()
        .map(|m| m.trigger_to_cb_us as f64 / 1000.0)
        .collect();
    let mut cb_dacs: Vec<f64> = metrics
        .iter()
        .map(|m| m.cb_to_dac_us as f64 / 1000.0)
        .collect();

    totals.sort_by(|a, b| a.total_cmp(b));
    trig_cbs.sort_by(|a, b| a.total_cmp(b));
    cb_dacs.sort_by(|a, b| a.total_cmp(b));

    let pct = |v: &[f64], p: f64| -> f64 {
        let idx = ((v.len() as f64 - 1.0) * p).round() as usize;
        v[idx.min(v.len() - 1)]
    };

    let over_50: Vec<_> = metrics
        .iter()
        .enumerate()
        .filter(|(_, m)| m.total_us > 50_000)
        .collect();

    println!("Launches recorded: {}", metrics.len());
    println!(
        "Total (trigger->DAC): min={:.2}ms  median={:.2}ms  p95={:.2}ms  p99={:.2}ms  max={:.2}ms",
        totals[0],
        pct(&totals, 0.50),
        pct(&totals, 0.95),
        pct(&totals, 0.99),
        totals[totals.len() - 1]
    );
    println!(
        "  trigger->callback : min={:.2}ms  median={:.2}ms  p99={:.2}ms  max={:.2}ms",
        trig_cbs[0],
        pct(&trig_cbs, 0.50),
        pct(&trig_cbs, 0.99),
        trig_cbs[trig_cbs.len() - 1]
    );
    println!(
        "  callback->DAC     : min={:.2}ms  median={:.2}ms  p99={:.2}ms  max={:.2}ms",
        cb_dacs[0],
        pct(&cb_dacs, 0.50),
        pct(&cb_dacs, 0.99),
        cb_dacs[cb_dacs.len() - 1]
    );
    println!(
        "Over 50 ms: {} / {} ({:.1}%)",
        over_50.len(),
        metrics.len(),
        100.0 * over_50.len() as f64 / metrics.len() as f64
    );
    for (i, m) in &over_50 {
        println!(
            "  outlier #{i}: total={:.2}ms (trig->cb={:.2}ms, cb->dac={:.2}ms)",
            m.total_us as f64 / 1000.0,
            m.trigger_to_cb_us as f64 / 1000.0,
            m.cb_to_dac_us as f64 / 1000.0
        );
    }
    println!(
        "Underruns: {}, stream errors: {}",
        main_out.underruns.load(Ordering::Relaxed),
        main_out.stream_errors.lock().unwrap().len()
    );

    let _ = fs::remove_dir_all(&cache_dir);
    Ok(())
}

fn cmd_test_continue(
    main_spec: &str,
    record: &Path,
    gain_db: f32,
    buffer_frames: Option<u32>,
    half1: &Path,
    half2: &Path,
) -> Result<()> {
    let cache_dir = temp_cache_dir("continue");
    let tracks = decode_files(&[half1.to_path_buf(), half2.to_path_buf()], &cache_dir)?;

    let (_host, main_dev, main_id, main_name) = find_device(main_spec, None)?;
    let mut main_out = OutputHandle::open(
        &main_dev,
        main_id,
        main_name,
        gain_db,
        buffer_frames,
        Some(record.to_path_buf()),
    )?;
    println!(
        "Continue test on '{}' ({} Hz, {} ch) -> {}",
        main_out.device_name,
        main_out.sample_rate,
        main_out.channels,
        record.display()
    );

    thread::sleep(Duration::from_millis(100));
    main_out.launch(0, &tracks[0], Instant::now(), 0.0, 0.0)?;
    main_out.set_follower(Some((1, &tracks[1])))?;

    let mut saw_continued = false;
    let mut saw_ended = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && !saw_ended {
        main_out.poll_cleanup();
        for ev in main_out.drain_events() {
            match ev.kind {
                CbEventKind::Continued => {
                    println!("  event: Continued into track {}", ev.track_idx + 1);
                    saw_continued = true;
                }
                CbEventKind::Ended => {
                    println!("  event: Ended track {}", ev.track_idx + 1);
                    if ev.track_idx == 1 {
                        saw_ended = true;
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(10));
    }

    let underruns = main_out.underruns.load(Ordering::Relaxed);
    let frames = main_out.finish_recording()?.unwrap_or(0);
    let _ = fs::remove_dir_all(&cache_dir);

    println!("Recorded {frames} frames, saw_continued={saw_continued}, saw_ended={saw_ended}, underruns={underruns}");

    // Analyze recorded WAV around the join point.
    let (sr, ch, samples) = wav::read_wav_f32(record)?;
    assert_eq!(ch, 2);
    // Find first and last non-zero frame.
    let total_f = samples.len() / 2;
    let first_nz = (0..total_f)
        .find(|&f| samples[f * 2].abs() > 1e-6)
        .context("recording is all silence")?;
    let last_nz = (0..total_f)
        .rev()
        .find(|&f| samples[f * 2].abs() > 1e-6)
        .context("recording is all silence")?;
    let active_frames = last_nz - first_nz + 1;
    let expected_48k = tracks[0].total_frames + tracks[1].total_frames;
    let expected_at_sr = ((expected_48k as f64) * (sr as f64) / 48_000.0).round() as usize;

    // Check max sample-to-sample step in the middle region (avoiding start/end edges).
    let join_approx = first_nz + ((tracks[0].total_frames as f64) * (sr as f64) / 48_000.0) as usize;
    let win_start = join_approx.saturating_sub(200).max(first_nz + 10);
    let win_end = (join_approx + 200).min(last_nz.saturating_sub(10));
    let mut max_step_overall = 0.0f32;
    for f in (first_nz + 10)..(last_nz.saturating_sub(10)) {
        let d = (samples[f * 2] - samples[(f - 1) * 2]).abs();
        if d > max_step_overall {
            max_step_overall = d;
        }
    }
    let mut max_step_join = 0.0f32;
    for f in win_start..win_end {
        let d = (samples[f * 2] - samples[(f - 1) * 2]).abs();
        if d > max_step_join {
            max_step_join = d;
        }
    }

    println!(
        "Analysis: active_frames={active_frames}, expected={expected_at_sr} (diff={} frames), max_step_overall={max_step_overall:.6}, max_step_around_join={max_step_join:.6}",
        (active_frames as isize) - (expected_at_sr as isize)
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_test_dual(
    main_spec: &str,
    preview_spec: &str,
    record: &Path,
    duration_secs: f64,
    gain_db: f32,
    buffer_frames: Option<u32>,
    main_file: &Path,
    preview_file: &Path,
) -> Result<()> {
    let cache_dir = temp_cache_dir("dual");
    let tracks = decode_files(
        &[main_file.to_path_buf(), preview_file.to_path_buf()],
        &cache_dir,
    )?;

    let (_mh, mdev, mid, mname) = find_device(main_spec, None)?;
    let (_ph, pdev, pid, pname) = find_device(preview_spec, None)?;
    if mid == pid {
        bail!("main and preview must be two different devices");
    }

    let mut main_out = OutputHandle::open(
        &mdev,
        mid,
        mname,
        gain_db,
        buffer_frames,
        Some(record.to_path_buf()),
    )?;
    let mut prev_out = OutputHandle::open(&pdev, pid, pname, gain_db, buffer_frames, None)?;

    println!(
        "Dual output test: main='{}' ({} Hz), preview='{}' ({} Hz)",
        main_out.device_name, main_out.sample_rate, prev_out.device_name, prev_out.sample_rate
    );

    thread::sleep(Duration::from_millis(100));
    main_out.launch(0, &tracks[0], Instant::now(), 0.0, 5.0)?;
    prev_out.launch(1, &tracks[1], Instant::now(), 0.0, 5.0)?;

    thread::sleep(Duration::from_secs_f64(duration_secs));

    main_out.stop()?;
    prev_out.stop()?;
    thread::sleep(Duration::from_millis(50));

    let main_u = main_out.underruns.load(Ordering::Relaxed);
    let prev_u = prev_out.underruns.load(Ordering::Relaxed);
    let prev_cb = prev_out.callbacks.load(Ordering::Relaxed);
    let frames = main_out.finish_recording()?.unwrap_or(0);
    let _ = prev_out.finish_recording()?;
    let _ = fs::remove_dir_all(&cache_dir);

    println!("Dual test done: recorded {frames} frames on main, main_underruns={main_u}, preview_underruns={prev_u}, preview_callbacks={prev_cb}");
    Ok(())
}

fn cmd_soak(
    main_spec: &str,
    minutes: f64,
    import_dir: &Path,
    gain_db: f32,
    buffer_frames: Option<u32>,
    workers: usize,
    worker_delay_ms: u64,
) -> Result<()> {
    let ffmpeg = find_bundled_ffmpeg()?;
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(import_dir)
        .with_context(|| format!("read import dir {}", import_dir.display()))?
    {
        let p = entry?.path();
        if p.is_file() {
            if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                let ext = ext.to_lowercase();
                if matches!(ext.as_str(), "mp3" | "wav" | "flac" | "m4a" | "ogg" | "opus" | "aiff")
                {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    if files.is_empty() {
        bail!("no audio files found in {}", import_dir.display());
    }

    let cache_dir = temp_cache_dir("soak");
    let tracks = decode_files(&files, &cache_dir)?;

    let (_host, main_dev, main_id, main_name) = find_device(main_spec, None)?;
    let mut main_out = OutputHandle::open(
        &main_dev,
        main_id,
        main_name,
        gain_db,
        buffer_frames,
        None,
    )?;

    println!(
        "Starting soak: {:.2} min on '{}' ({} Hz, {} ch, buffer={:?}, {} import workers, {} files)",
        minutes,
        main_out.device_name,
        main_out.sample_rate,
        main_out.channels,
        buffer_frames,
        workers,
        files.len()
    );

    let stop = Arc::new(AtomicBool::new(false));
    let decodes_done = Arc::new(AtomicU64::new(0));
    let decode_errors = Arc::new(AtomicU64::new(0));

    // Spawn background FFmpeg decode workers (in-memory sink: zero SSD writes during soak).
    let mut worker_handles = Vec::new();
    for w in 0..workers {
        let stop_c = stop.clone();
        let done_c = decodes_done.clone();
        let err_c = decode_errors.clone();
        let files_c = files.clone();
        let ffmpeg_c = ffmpeg.clone();
        worker_handles.push(thread::spawn(move || {
            let mut idx = w % files_c.len();
            while !stop_c.load(Ordering::Relaxed) {
                let f = &files_c[idx];
                match decode_to_sink(&ffmpeg_c, f) {
                    Ok(_) => {
                        done_c.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => {
                        err_c.fetch_add(1, Ordering::Relaxed);
                    }
                }
                idx = (idx + 1) % files_c.len();
                if worker_delay_ms > 0 && !stop_c.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(worker_delay_ms));
                }
            }
        }));
    }

    let start = Instant::now();
    let total_dur = Duration::from_secs_f64(minutes * 60.0);
    let mut track_cursor = 0usize;
    main_out.launch(0, &tracks[0], Instant::now(), 0.0, 5.0)?;
    if tracks.len() > 1 {
        main_out.set_follower(Some((1, &tracks[1])))?;
    }

    let mut last_report = Instant::now();
    let mut launches = 1u64;

    while start.elapsed() < total_dur {
        main_out.poll_cleanup();
        let _ = main_out.drain_metrics();
        for ev in main_out.drain_events() {
            match ev.kind {
                CbEventKind::Continued => {
                    track_cursor = ev.track_idx;
                    let next = (track_cursor + 1) % tracks.len();
                    let _ = main_out.set_follower(Some((next, &tracks[next])));
                }
                CbEventKind::Ended => {
                    track_cursor = (track_cursor + 1) % tracks.len();
                    let _ = main_out.launch(track_cursor, &tracks[track_cursor], Instant::now(), 0.0, 5.0);
                    launches += 1;
                    let next = (track_cursor + 1) % tracks.len();
                    let _ = main_out.set_follower(Some((next, &tracks[next])));
                }
            }
        }
        if last_report.elapsed() >= Duration::from_secs(60) {
            last_report = Instant::now();
            println!(
                "[{:>5.1}m] underruns={} callbacks={} decodes={} decode_errs={} stream_errs={}",
                start.elapsed().as_secs_f64() / 60.0,
                main_out.underruns.load(Ordering::Relaxed),
                main_out.callbacks.load(Ordering::Relaxed),
                decodes_done.load(Ordering::Relaxed),
                decode_errors.load(Ordering::Relaxed),
                main_out.stream_errors.lock().unwrap().len(),
            );
        }
        thread::sleep(Duration::from_millis(50));
    }

    stop.store(true, Ordering::Relaxed);
    main_out.stop()?;
    thread::sleep(Duration::from_millis(50));

    let underruns = main_out.underruns.load(Ordering::Relaxed);
    let callbacks = main_out.callbacks.load(Ordering::Relaxed);
    let stream_errs = main_out.stream_errors.lock().unwrap().len();
    drop(main_out);

    for h in worker_handles {
        let _ = h.join();
    }
    let _ = fs::remove_dir_all(&cache_dir);

    println!(
        "SOAK COMPLETE ({:.2} min): underruns={underruns}, callbacks={callbacks}, launches={launches}, decodes={}, decode_errs={}, stream_errs={stream_errs}",
        start.elapsed().as_secs_f64() / 60.0,
        decodes_done.load(Ordering::Relaxed),
        decode_errors.load(Ordering::Relaxed),
    );
    Ok(())
}
