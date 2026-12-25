//! Integration tests verifying every L3 Player gate requirement (`05` §2, `03` §3 & §9).

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ebur128::{EbuR128, Mode};
use loudnorm_core::engine::{FfmpegEngine, LoudnormParams, Measurement, plan_gain};
use loudnorm_live::analysis::analyze_file;
use loudnorm_live::fake::RecordingOutput;
use loudnorm_live::pcm_cache::{DEFAULT_MAX_BYTES, PCM_SAMPLE_RATE, PcmCache};
use loudnorm_live::player::PlayerCore;
use loudnorm_live::types::{
    Command, EndReason, Follower, PcmRef, PlayerEvent, Sha256, TrackId, Which,
};
use tokio_util::sync::CancellationToken;

fn write_sine_pcm(
    path: &Path,
    freq_hz: f64,
    amp: f32,
    start_frame: usize,
    frames: usize,
) -> PcmRef {
    let mut raw = Vec::with_capacity(frames * 8);
    for i in 0..frames {
        let t = ((start_frame + i) as f64) / f64::from(PCM_SAMPLE_RATE);
        let s = ((2.0 * std::f64::consts::PI * freq_hz * t).sin() as f32) * amp;
        raw.extend_from_slice(&s.to_le_bytes());
        raw.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, &raw).unwrap();
    let hash_byte = (frames & 0xff) as u8;
    PcmRef {
        sha256: Sha256([hash_byte; 32]),
        path: path.to_path_buf(),
        frames: frames as u64,
    }
}

fn max_sample_step_left(interleaved: &[f32]) -> f32 {
    let mut max_step = 0.0f32;
    let frames = interleaved.len() / 2;
    for f in 1..frames {
        let d = (interleaved[f * 2] - interleaved[(f - 1) * 2]).abs();
        if d > max_step {
            max_step = d;
        }
    }
    max_step
}

fn engine_dir() -> std::path::PathBuf {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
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

#[test]
fn every_action_in_03_3_2_has_no_click() {
    let dir = tempfile::tempdir().unwrap();
    let amp = 0.4f32;
    let freq = 440.0f64;
    let wave_max_step =
        ((2.0 * std::f64::consts::PI * freq / f64::from(PCM_SAMPLE_RATE)) as f32) * amp;
    // Allow 5% margin for simultaneous ramp slope on a single sine wave.
    let single_limit = wave_max_step * 1.05;

    let track_a = write_sine_pcm(&dir.path().join("a.pcm"), freq, amp, 0, 48_000 * 6);
    let track_b = write_sine_pcm(&dir.path().join("b.pcm"), freq, amp, 0, 48_000 * 6);

    let (output, bank) = RecordingOutput::new();
    let main_id = bank.add_device("main", "Virtual Main", 48_000, 2);
    let mut player = PlayerCore::new(output).with_sync_reader(true);
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });
    player.handle_command(Command::SetFades {
        crossfade: Duration::from_millis(500),
        fade_out: Duration::from_millis(500),
        fade_in: true,
    });

    // 1. Launch from silence (5 ms ramp).
    player.handle_command(Command::Launch {
        track: TrackId("a".into()),
        source: track_a.clone(),
        gain_db: 0.0,
    });
    bank.render_frames(&main_id, 48_000, 512);
    let rec = bank.recorded_samples(&main_id);
    assert!(
        max_sample_step_left(&rec) <= single_limit,
        "launch from silence clicked: {:.6} > {:.6}",
        max_sample_step_left(&rec),
        single_limit
    );

    // 2. Jump (10 ms fade-out + 10 ms fade-in).
    bank.clear_recording(&main_id);
    player.handle_command(Command::Jump {
        to: Duration::from_secs(2),
    });
    bank.render_frames(&main_id, 48_000, 512);
    let rec = bank.recorded_samples(&main_id);
    assert!(
        max_sample_step_left(&rec) <= single_limit,
        "jump clicked: {:.6} > {:.6}",
        max_sample_step_left(&rec),
        single_limit
    );

    // 3. Pause -> silence -> Resume (10 ms fade down & up).
    bank.clear_recording(&main_id);
    player.handle_command(Command::Pause);
    bank.render_frames(&main_id, 24_000, 512);
    let pos_while_paused = player.snapshot().main_position;
    bank.render_frames(&main_id, 24_000, 512);
    assert_eq!(
        player.snapshot().main_position,
        pos_while_paused,
        "position must stay frozen while paused"
    );
    player.handle_command(Command::Resume);
    bank.render_frames(&main_id, 24_000, 512);
    let rec = bank.recorded_samples(&main_id);
    assert!(
        max_sample_step_left(&rec) <= single_limit,
        "pause/resume clicked: {:.6} > {:.6}",
        max_sample_step_left(&rec),
        single_limit
    );

    // 4. SetGain (0.5 s smooth ramp: +3 dB).
    bank.clear_recording(&main_id);
    player.handle_command(Command::SetGain { gain_db: 3.0 });
    bank.render_frames(&main_id, 48_000, 512);
    let rec = bank.recorded_samples(&main_id);
    let louder_limit = single_limit * 10.0_f32.powf(3.0 / 20.0);
    assert!(
        max_sample_step_left(&rec) <= louder_limit,
        "SetGain clicked: {:.6} > {:.6}",
        max_sample_step_left(&rec),
        louder_limit
    );

    // 5. Launch while playing (fade_in = true => constant-sum crossfade, max step <= louder_limit).
    bank.clear_recording(&main_id);
    player.handle_command(Command::Launch {
        track: TrackId("b".into()),
        source: track_b.clone(),
        gain_db: 0.0,
    });
    bank.render_frames(&main_id, 48_000, 512);
    let rec = bank.recorded_samples(&main_id);
    assert!(
        max_sample_step_left(&rec) <= louder_limit,
        "crossfade (fade_in=true) clicked: {:.6} > {:.6}",
        max_sample_step_left(&rec),
        louder_limit
    );

    // 6. Launch while playing (fade_in = false => new starts at full level over 5 ms while old fades out;
    //    sum of two waves has max step <= 2 * wave_max_step * 1.05).
    player.handle_command(Command::SetFades {
        crossfade: Duration::from_millis(500),
        fade_out: Duration::from_millis(500),
        fade_in: false,
    });
    bank.clear_recording(&main_id);
    player.handle_command(Command::Launch {
        track: TrackId("a".into()),
        source: track_a,
        gain_db: 0.0,
    });
    bank.render_frames(&main_id, 48_000, 512);
    let rec = bank.recorded_samples(&main_id);
    assert!(
        max_sample_step_left(&rec) <= single_limit * 2.0,
        "crossfade (fade_in=false) clicked: {:.6} > {:.6}",
        max_sample_step_left(&rec),
        single_limit * 2.0
    );

    // 7. FadeOut (500 ms fade -> silence).
    bank.clear_recording(&main_id);
    player.handle_command(Command::FadeOut);
    bank.render_frames(&main_id, 48_000, 512);
    let rec = bank.recorded_samples(&main_id);
    assert!(
        max_sample_step_left(&rec) <= single_limit,
        "FadeOut clicked: {:.6} > {:.6}",
        max_sample_step_left(&rec),
        single_limit
    );
    // Tail must be exact silence.
    assert!(rec[rec.len() - 2000..].iter().all(|&s| s.abs() < 1e-6));
    let events = player.drain_events();
    assert!(events.iter().any(|e| matches!(
        e,
        PlayerEvent::Ended {
            why: EndReason::FadedOut,
            ..
        }
    )));

    // 8. Stop (10 ms fade -> silence).
    player.handle_command(Command::Launch {
        track: TrackId("b".into()),
        source: track_b,
        gain_db: 0.0,
    });
    bank.render_frames(&main_id, 24_000, 512);
    bank.clear_recording(&main_id);
    player.handle_command(Command::Stop);
    bank.render_frames(&main_id, 12_000, 512);
    let rec = bank.recorded_samples(&main_id);
    assert!(
        max_sample_step_left(&rec) <= single_limit,
        "Stop clicked: {:.6} > {:.6}",
        max_sample_step_left(&rec),
        single_limit
    );
    assert!(rec[rec.len() - 2000..].iter().all(|&s| s.abs() < 1e-6));
    let events = player.drain_events();
    assert!(events.iter().any(|e| matches!(
        e,
        PlayerEvent::Ended {
            why: EndReason::Stopped,
            ..
        }
    )));
}

#[test]
fn continue_produces_one_unbroken_sine_wave_with_zero_sample_error() {
    let dir = tempfile::tempdir().unwrap();
    let amp = 0.5f32;
    let freq = 440.0f64;
    let half_frames = 48_000; // 1.0 s each
    let half1 = write_sine_pcm(&dir.path().join("half1.pcm"), freq, amp, 0, half_frames);
    let half2 = write_sine_pcm(
        &dir.path().join("half2.pcm"),
        freq,
        amp,
        half_frames,
        half_frames,
    );

    let (output, bank) = RecordingOutput::new();
    let main_id = bank.add_device("main", "Virtual Main", 48_000, 2);
    let mut player = PlayerCore::new(output).with_sync_reader(true);
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });

    player.handle_command(Command::Launch {
        track: TrackId("h1".into()),
        source: half1,
        gain_db: 0.0,
    });
    player.handle_command(Command::SetFollower(Some(Follower {
        track: TrackId("h2".into()),
        source: half2,
        gain_db: 0.0,
    })));

    // Render 2.2 seconds so both halves + 2 ms limiter delay finish completely.
    bank.render_frames(&main_id, 48_000 * 2 + 9_600, 512);

    let events = player.drain_events();
    assert!(events.contains(&PlayerEvent::Continued {
        from: TrackId("h1".into()),
        to: TrackId("h2".into()),
    }));
    assert!(events.contains(&PlayerEvent::Ended {
        track: TrackId("h2".into()),
        why: EndReason::Finished,
    }));

    let rec = bank.recorded_samples(&main_id);
    // LookAheadLimiter has a fixed 2 ms (96-frame) delay and is transparent (gain=1.0)
    // for amp = 0.5 < -1 dBTP. Check every frame from 1000..192000 (past the initial 5 ms ramp)
    // directly against the ideal continuous 2-second 440 Hz sine wave!
    let delay = 96usize;
    let mut max_err = 0.0f32;
    let mut max_err_join = 0.0f32;
    for f in 1000..(half_frames * 2) {
        let t = (f as f64) / f64::from(PCM_SAMPLE_RATE);
        let expected = ((2.0 * std::f64::consts::PI * freq * t).sin() as f32) * amp;
        let got = rec[(f + delay) * 2];
        let err = (got - expected).abs();
        max_err = max_err.max(err);
        if (half_frames - 200..=half_frames + 200).contains(&f) {
            max_err_join = max_err_join.max(err);
        }
    }
    assert!(
        max_err < 1e-6,
        "continue sine wave mismatch: max_err={max_err:.3e}, join={max_err_join:.3e}"
    );
    // Sample right after the end of half2 must be silence.
    assert_eq!(rec[(half_frames * 2 + delay) * 2], 0.0);
}

#[tokio::test]
async fn ten_tracks_from_minus30_to_minus6_lufs_play_within_1lu_of_house_level() {
    let dir = tempfile::tempdir().unwrap();
    let cache = PcmCache::open(dir.path().join("cache"), DEFAULT_MAX_BYTES).unwrap();
    let engine = Arc::new(FfmpegEngine::in_dir(&engine_dir()));
    let cancel = CancellationToken::new();

    let house_level = LoudnormParams {
        i: -18.0,
        tp: -1.0,
        lra: 11.0,
    };

    // 9 steady tracks spanning −30 to −6 LUFS + 1 peaky track that hits the −1 dBTP peak cap.
    let target_lufs_list: [f64; 9] = [-30.0, -27.0, -24.0, -21.0, -18.0, -15.0, -12.0, -9.0, -6.0];
    let mut sources: Vec<(String, std::path::PathBuf)> = Vec::new();
    for (idx, &lufs) in target_lufs_list.iter().enumerate() {
        let wav = dir.path().join(format!("track_{idx}.wav"));
        // 440 Hz stereo sine: amplitude `a` has loudness ≈ 20*log10(a) - 0.691 LUFS (close to a).
        let amp = 10.0_f64.powf((lufs + 0.691) / 20.0).min(0.95) as f32;
        write_wav_tone(&wav, 440.0 + (idx as f64) * 30.0, amp, 48_000 * 3);
        sources.push((format!("steady_{lufs}"), wav));
    }
    // 10th track: very quiet bed (−34 LUFS) with sharp 0 dBFS impulses -> peak-capped at −1 dBTP!
    let peaky_wav = dir.path().join("track_9_peaky.wav");
    write_peaky_wav(&peaky_wav, 48_000 * 3);
    sources.push(("peaky_capped".into(), peaky_wav));

    let (output, bank) = RecordingOutput::new();
    let main_id = bank.add_device("main", "Virtual Main", 48_000, 2);
    let mut player = PlayerCore::new(output).with_sync_reader(true);
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });

    let mut saw_capped = false;
    for (label, wav_path) in &sources {
        let analyzed = analyze_file(engine.as_ref(), &cache, wav_path, None, &cancel)
            .await
            .expect("analyze track");
        let m = Measurement {
            input_i: analyzed.analysis.integrated_lufs,
            input_tp: analyzed.analysis.true_peak_dbtp,
            ..Measurement::default()
        };
        let plan = plan_gain(&m, &house_level);

        bank.clear_recording(&main_id);
        player.handle_command(Command::Launch {
            track: TrackId(label.clone()),
            source: analyzed.pcm.clone(),
            gain_db: plan.gain_db as f32,
        });
        // Render full 3 s track + 100 ms tail.
        bank.render_frames(&main_id, 48_000 * 3 + 4_800, 512);
        let rec = bank.recorded_samples(&main_id);

        let mut meter = EbuR128::new(2, 48_000, Mode::I | Mode::TRUE_PEAK).unwrap();
        meter.add_frames_f32(&rec).unwrap();
        let out_i = meter.loudness_global().unwrap();
        let out_tp_lin = meter.true_peak(0).unwrap().max(meter.true_peak(1).unwrap());
        let out_tp = 20.0 * out_tp_lin.log10();

        assert!(
            out_tp <= -1.0 + 0.05,
            "{label}: true peak {out_tp:.2} dBTP exceeded ceiling"
        );
        if plan.limited_by_peak {
            saw_capped = true;
            assert!(
                out_i < house_level.i,
                "{label}: capped track should be quieter than house"
            );
        } else {
            assert!(
                (out_i - house_level.i).abs() <= 1.0,
                "{label}: played at {out_i:.2} LUFS (expected {:.1} ± 1.0 LUFS)",
                house_level.i
            );
        }
    }
    assert!(
        saw_capped,
        "expected at least one peak-capped track in the 10-track set"
    );
}

#[test]
fn preview_never_reaches_main_and_disconnect_pauses_main() {
    let dir = tempfile::tempdir().unwrap();
    let main_pcm = write_sine_pcm(&dir.path().join("main.pcm"), 440.0, 0.3, 0, 48_000 * 2);
    let prev_pcm = write_sine_pcm(&dir.path().join("prev.pcm"), 1000.0, 0.5, 0, 48_000 * 2);

    let (output, bank) = RecordingOutput::new();
    let main_id = bank.add_device("main", "Virtual Main", 48_000, 2);
    let prev_id = bank.add_device("prev", "Virtual Headphones", 44_100, 2);
    let mut player = PlayerCore::new(output).with_sync_reader(true);

    // Same device for main and preview must NOT open preview.
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: Some(main_id.clone()),
    });
    assert!(bank.is_open(&main_id));
    assert!(!bank.is_open(&prev_id));

    // PreviewStart with no preview device does nothing.
    player.handle_command(Command::PreviewStart {
        track: TrackId("p".into()),
        source: prev_pcm.clone(),
        gain_db: 0.0,
        from: Duration::ZERO,
    });
    bank.render_frames(&main_id, 4096, 512);
    assert!(bank.recorded_samples(&main_id).iter().all(|&s| s == 0.0));

    // Now open distinct preview device at 44.1 kHz.
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: Some(prev_id.clone()),
    });
    assert!(bank.is_open(&prev_id));

    bank.clear_recording(&main_id);
    player.handle_command(Command::PreviewStart {
        track: TrackId("p".into()),
        source: prev_pcm,
        gain_db: 0.0,
        from: Duration::from_millis(200),
    });
    bank.render_frames(&main_id, 24_000, 512);
    bank.render_frames(&prev_id, 22_050, 512);

    // Main must remain 100% digital zero while preview plays!
    assert!(
        bank.recorded_samples(&main_id).iter().all(|&s| s == 0.0),
        "preview leaked into main output!"
    );
    let prev_peak = bank
        .recorded_samples(&prev_id)
        .iter()
        .fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        prev_peak > 0.4,
        "preview should be playing (peak={prev_peak})"
    );

    // Simulate disconnect on main while playing -> emits OutputLost and pauses.
    player.handle_command(Command::Launch {
        track: TrackId("m".into()),
        source: main_pcm,
        gain_db: 0.0,
    });
    bank.render_frames(&main_id, 4096, 512);
    assert!(player.snapshot().main_playing);
    assert!(!player.snapshot().main_paused);

    bank.simulate_disconnect(&main_id, "Device disconnected");
    let events = player.drain_events();
    assert!(events.contains(&PlayerEvent::OutputLost {
        which: Which::Main,
        name: "Virtual Main".into(),
    }));
    // Render one callback so the Pause command takes effect.
    bank.render_frames(&main_id, 1024, 512);
    assert!(player.snapshot().main_paused);
}

#[test]
fn real_reader_thread_with_preloaded_head_plays_cleanly_without_underruns() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = write_sine_pcm(&dir.path().join("full.pcm"), 440.0, 0.3, 0, 48_000 * 3);

    let (output, bank) = RecordingOutput::new();
    let main_id = bank.add_device("main", "Virtual Main", 48_000, 2);
    let mut player = PlayerCore::new(output); // real reader thread (sync_reader = false)
    player.preload_head(pcm.sha256, &pcm.path).unwrap();
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });
    player.handle_command(Command::Launch {
        track: TrackId("t".into()),
        source: pcm,
        gain_db: 0.0,
    });

    // Give the reader thread time to fill the 2 s ring buffer, then render in realistic paces.
    for _ in 0..32 {
        std::thread::sleep(Duration::from_millis(5));
        bank.render_frames(&main_id, 4800, 512);
    }
    let snap = player.snapshot();
    assert_eq!(snap.main_underruns, 0);
    let events = player.drain_events();
    assert!(events.contains(&PlayerEvent::Ended {
        track: TrackId("t".into()),
        why: EndReason::Finished,
    }));
}

fn write_wav_tone(path: &Path, freq_hz: f64, amp: f32, frames: usize) {
    let data_bytes = (frames * 2 * 4) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&PCM_SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(PCM_SAMPLE_RATE * 8).to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..frames {
        let t = (i as f64) / f64::from(PCM_SAMPLE_RATE);
        let s = ((2.0 * std::f64::consts::PI * freq_hz * t).sin() as f32) * amp;
        out.extend_from_slice(&s.to_le_bytes());
        out.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, out).unwrap();
}

fn write_peaky_wav(path: &Path, frames: usize) {
    let data_bytes = (frames * 2 * 4) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&PCM_SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(PCM_SAMPLE_RATE * 8).to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..frames {
        let t = (i as f64) / f64::from(PCM_SAMPLE_RATE);
        let bed = ((2.0 * std::f64::consts::PI * 440.0 * t).sin() as f32) * 0.02;
        // Brief high-peak transient every 0.5 s (peak ≈ 0.90, integrated loudness ≈ −33 LUFS).
        let s = if i % 24_000 == 12_000 { 0.90 } else { bed };
        out.extend_from_slice(&s.to_le_bytes());
        out.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, out).unwrap();
}
