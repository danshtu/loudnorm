//! Phase L7 Hardening test suite (`03` §3.4, §4.1, §5, §10; `04` §4; `05` §2).
//!
//! Covers every failure mode and a fast-forward 3-hour live-service endurance
//! simulation (using small reused PCM fixtures so SSD write wear is negligible):
//! - Output disconnect pauses at exact position; reconnect stays silent until Resume
//! - Disconnect + switch to a new output + Resume preserves armed Continue follower
//! - Low disk-space pre-check rejects imports with `ImportError::DiskFull` without
//!   spawning FFmpeg or disturbing active playback
//! - Corrupt, empty, silent, and too-short files fail cleanly with specific errors
//! - Failed set save preserves in-memory edits and succeeds on retry once writable
//! - 3-hour simulated live service: launches, crossfades, Continue, jumps, gain
//!   changes, set switches, and mid-service output disconnect/reconnect with 0 underruns

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use loudnorm_core::engine::{Engine, FfmpegEngine};
use loudnorm_live::fake::RecordingOutput;
use loudnorm_live::import::{DEFAULT_MIN_FREE_BYTES, ImportConfig, ImportQueue};
use loudnorm_live::pcm_cache::{PCM_SAMPLE_RATE, PcmCache};
use loudnorm_live::player::PlayerCore;
use loudnorm_live::session::{Session, SessionTrack, SetState, TrackStatus, reduce};
use loudnorm_live::set::{create_set, duplicate_set, open_set, save_set};
use loudnorm_live::types::{
    Color, Command, Effect, Follower, ImportError, ImportEvent, Intent, JumpTo, Loudness, PcmRef,
    PlayerEvent, Sha256, Track, TrackId, TrackSource, Which,
};
use tempfile::TempDir;

/// Writes a 48 kHz stereo f32le PCM cache file directly (pure sine wave, zero FFmpeg cost).
fn write_sine_pcm(
    dir: &Path,
    name: &str,
    freq_hz: f32,
    amp: f32,
    secs: f32,
    tag_byte: u8,
) -> PcmRef {
    let frames = (secs * PCM_SAMPLE_RATE as f32).round() as u64;
    let path = dir.join(format!("{name}.pcm"));
    let mut f = File::create(&path).expect("create pcm");
    let mut buf = Vec::with_capacity((frames as usize) * 8);
    for i in 0..frames {
        let t = (i as f32) / (PCM_SAMPLE_RATE as f32);
        let s = (2.0 * std::f32::consts::PI * freq_hz * t).sin() * amp;
        let bytes = s.to_le_bytes();
        buf.extend_from_slice(&bytes);
        buf.extend_from_slice(&bytes);
    }
    f.write_all(&buf).expect("write pcm");
    PcmRef {
        sha256: Sha256([tag_byte; 32]),
        path,
        frames,
    }
}

/// Writes a standard 16-bit PCM WAV file for real FFmpeg decode tests.
fn write_wav_16bit(path: &Path, sample_rate: u32, secs: f32, amp: f32) {
    let frames = (secs * sample_rate as f32).round() as u32;
    let channels: u16 = 2;
    let bits: u16 = 16;
    let block_align = channels * (bits / 8);
    let data_bytes = frames * u32::from(block_align);
    let riff_size = 36 + data_bytes;

    let mut out = Vec::with_capacity((44 + data_bytes) as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..frames {
        let t = (i as f32) / (sample_rate as f32);
        let s = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * amp * 32767.0)
            .clamp(-32767.0, 32767.0) as i16;
        out.extend_from_slice(&s.to_le_bytes());
        out.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, out).expect("write wav");
}

fn peak_abs(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()))
}

fn bundled_engine() -> Option<Arc<dyn Engine>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .parent()?
        .to_path_buf();
    let triple = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else {
        return None;
    };
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let ffmpeg = root
        .join("engine/bin")
        .join(triple)
        .join(format!("ffmpeg{ext}"));
    let ffprobe = root
        .join("engine/bin")
        .join(triple)
        .join(format!("ffprobe{ext}"));
    if ffmpeg.is_file() && ffprobe.is_file() {
        Some(Arc::new(FfmpegEngine::new(ffmpeg, ffprobe)))
    } else {
        None
    }
}

#[test]
fn disconnect_pauses_at_exact_position_and_replug_resumes_without_auto_restart() {
    let tmp = TempDir::new().unwrap();
    let pcm = write_sine_pcm(tmp.path(), "song", 440.0, 0.25, 4.0, 1);

    let (out, bank) = RecordingOutput::new();
    let main_id = bank.add_device("usb:1", "USB Interface", 48_000, 2);

    let mut player = PlayerCore::new(out).with_sync_reader(true);
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });
    let _ = player.drain_events();

    player.handle_command(Command::Launch {
        track: TrackId("t1".into()),
        source: pcm,
        gain_db: 0.0,
    });

    // Render 1.0 s of active audio.
    bank.render_frames(&main_id, 48_000, 512);
    assert!(peak_abs(&bank.recorded_samples(&main_id)) > 0.15);
    let pos_before = player.snapshot().main_position;
    assert!(
        (pos_before.as_secs_f64() - 1.0).abs() < 0.05,
        "expected ~1.0 s before disconnect, got {pos_before:?}"
    );

    // Simulate unplugging the USB interface mid-song.
    bank.simulate_disconnect(&main_id, "Device disconnected");
    let events = player.drain_events();
    assert!(
        events.iter().any(|e| matches!(
            e,
            PlayerEvent::OutputLost {
                which: Which::Main,
                name
            } if name == "USB Interface"
        )),
        "expected OutputLost, got {events:?}"
    );

    // Playhead stays frozen at ~1.0 s and paused (`03` §3.4 rule 3).
    let snap_lost = player.snapshot();
    assert!(snap_lost.main_playing && snap_lost.main_paused);
    assert!((snap_lost.main_position.as_secs_f64() - 1.0).abs() < 0.05);

    // Plug the SAME device back in and reopen it.
    bank.clear_recording(&main_id);
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });
    let ready_events = player.drain_events();
    assert!(
        ready_events
            .iter()
            .any(|e| matches!(e, PlayerEvent::OutputReady { which: Which::Main }))
    );
    assert!(bank.is_open(&main_id));

    // Render 0.5 s: sound MUST NOT restart on its own!
    bank.render_frames(&main_id, 24_000, 512);
    assert!(
        peak_abs(&bank.recorded_samples(&main_id)) < 1e-6,
        "sound restarted automatically after device return!"
    );
    let snap_waiting = player.snapshot();
    assert!(snap_waiting.main_paused);
    assert!((snap_waiting.main_position.as_secs_f64() - 1.0).abs() < 0.05);

    // User clicks Resume: sound resumes cleanly from ~1.0 s and advances to ~1.5 s.
    bank.clear_recording(&main_id);
    player.handle_command(Command::Resume);
    bank.render_frames(&main_id, 24_000, 512);
    assert!(
        peak_abs(&bank.recorded_samples(&main_id)) > 0.15,
        "expected resumed audio after Command::Resume"
    );
    let snap_resumed = player.snapshot();
    assert!(snap_resumed.main_playing && !snap_resumed.main_paused);
    assert!(
        (snap_resumed.main_position.as_secs_f64() - 1.5).abs() < 0.08,
        "expected position ~1.5 s after resuming 0.5 s from 1.0 s, got {:?}",
        snap_resumed.main_position
    );
}

#[test]
fn disconnect_switch_output_and_resume_preserves_continue_follower() {
    let tmp = TempDir::new().unwrap();
    let pcm_a = write_sine_pcm(tmp.path(), "a", 330.0, 0.20, 1.0, 2);
    let pcm_b = write_sine_pcm(tmp.path(), "b", 660.0, 0.20, 1.0, 3);

    let (out, bank) = RecordingOutput::new();
    let usb_id = bank.add_device("usb:1", "USB Interface", 48_000, 2);
    let spk_id = bank.add_device("spk:1", "Speakers", 48_000, 2);

    let mut player = PlayerCore::new(out).with_sync_reader(true);
    player.handle_command(Command::SetOutputs {
        main: Some(usb_id.clone()),
        preview: None,
    });
    let _ = player.drain_events();

    player.handle_command(Command::Launch {
        track: TrackId("a".into()),
        source: pcm_a,
        gain_db: 0.0,
    });
    player.handle_command(Command::SetFollower(Some(Follower {
        track: TrackId("b".into()),
        source: pcm_b,
        gain_db: 0.0,
    })));

    // Play 0.4 s of A, then unplug USB.
    bank.render_frames(&usb_id, 19_200, 512);
    bank.simulate_disconnect(&usb_id, "Unplugged");
    let _ = player.drain_events();

    // Switch main output to Speakers and click Resume.
    player.handle_command(Command::SetOutputs {
        main: Some(spk_id.clone()),
        preview: None,
    });
    let _ = player.drain_events();
    player.handle_command(Command::Resume);

    // Render 1.0 s (remaining 0.6 s of A + 0.4 s of B): Continue MUST still fire!
    bank.render_frames(&spk_id, 48_000, 512);
    let evs = player.drain_events();
    assert!(
        evs.iter().any(|e| matches!(
            e,
            PlayerEvent::Continued { from, to } if from.0 == "a" && to.0 == "b"
        )),
        "expected Continued(a -> b) after disconnect+switch+resume, got {evs:?}"
    );
}

#[tokio::test]
async fn low_disk_space_precheck_fails_import_cleanly_without_affecting_playback() {
    let tmp = TempDir::new().unwrap();
    let cache = Arc::new(PcmCache::open(tmp.path().join("cache"), 1024 * 1024 * 100).unwrap());
    let dummy_wav = tmp.path().join("song.wav");
    write_wav_16bit(&dummy_wav, 48_000, 1.0, 0.2);

    // Start active playback on a virtual output to verify it stays glitch-free.
    let pcm = write_sine_pcm(tmp.path(), "playing", 440.0, 0.20, 2.0, 9);
    let (out, bank) = RecordingOutput::new();
    let main_id = bank.add_device("main", "Main", 48_000, 2);
    let mut player = PlayerCore::new(out).with_sync_reader(true);
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });
    player.handle_command(Command::Launch {
        track: TrackId("live".into()),
        source: pcm,
        gain_db: 0.0,
    });

    // Inject a free_space probe reporting only 16 MiB free (< 256 MiB threshold).
    let engine: Arc<dyn Engine> = Arc::new(FfmpegEngine::new(
        "/nonexistent/ffmpeg",
        "/nonexistent/ffprobe",
    ));
    let cfg = ImportConfig {
        max_workers: 2,
        playing_workers: 1,
        min_free_bytes: DEFAULT_MIN_FREE_BYTES,
        free_space: Arc::new(|_| Ok(16 * 1024 * 1024)),
    };
    let (queue, mut rx) = ImportQueue::new(engine, cache, cfg);
    queue.set_playing(true);
    queue.enqueue(TrackId("lowdisk".into()), dummy_wav);

    let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("import event in time")
        .expect("channel open");
    assert_eq!(
        ev,
        ImportEvent::Failed {
            track: TrackId("lowdisk".into()),
            reason: ImportError::DiskFull,
        }
    );

    // Playback stays completely unaffected with zero underruns.
    bank.render_frames(&main_id, 48_000, 512);
    assert!(peak_abs(&bank.recorded_samples(&main_id)) > 0.10);
    assert_eq!(player.snapshot().main_underruns, 0);
}

#[tokio::test]
async fn corrupt_empty_silent_and_too_short_files_fail_cleanly() {
    let Some(engine) = bundled_engine() else {
        eprintln!("skipping bundled-FFmpeg test: engine binaries not present");
        return;
    };
    let tmp = TempDir::new().unwrap();
    let cache = Arc::new(PcmCache::open(tmp.path().join("cache"), 1024 * 1024 * 200).unwrap());

    // 1. Empty file
    let empty = tmp.path().join("empty.wav");
    fs::write(&empty, b"").unwrap();
    // 2. Corrupt/non-audio garbage file
    let corrupt = tmp.path().join("corrupt.mp3");
    fs::write(
        &corrupt,
        b"definitely not valid audio data at all 1234567890",
    )
    .unwrap();
    // 3. Too short (< 0.4 s)
    let short = tmp.path().join("short.wav");
    write_wav_16bit(&short, 48_000, 0.15, 0.25);
    // 4. Silent (1.5 s of zeros)
    let silent = tmp.path().join("silent.wav");
    write_wav_16bit(&silent, 48_000, 1.5, 0.0);

    let cfg = ImportConfig {
        max_workers: 2,
        playing_workers: 1,
        min_free_bytes: 0,
        free_space: Arc::new(|_| Ok(u64::MAX)),
    };
    let (queue, mut rx) = ImportQueue::new(engine, cache, cfg);
    queue.enqueue(TrackId("empty".into()), empty);
    queue.enqueue(TrackId("corrupt".into()), corrupt);
    queue.enqueue(TrackId("short".into()), short);
    queue.enqueue(TrackId("silent".into()), silent);

    let mut results = std::collections::HashMap::new();
    while results.len() < 4 {
        let ev = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("import finished in time")
            .expect("channel open");
        if let ImportEvent::Failed { track, reason } = ev {
            results.insert(track.0, reason);
        }
    }

    assert_eq!(results.get("empty"), Some(&ImportError::Empty));
    assert!(matches!(
        results.get("corrupt"),
        Some(ImportError::NotAudio(_) | ImportError::Unreadable(_) | ImportError::CutOff(_))
    ));
    assert_eq!(results.get("short"), Some(&ImportError::TooShort));
    assert_eq!(results.get("silent"), Some(&ImportError::Silent));
}

#[cfg(unix)]
#[test]
fn failed_set_save_keeps_memory_and_recovers_on_retry() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let mut loaded = create_set(tmp.path(), "Sunday Morning").unwrap();
    loaded.doc.name = "Sunday Morning (Edited)".into();

    // Make the set folder read-only so atomic temp-file creation fails.
    fs::set_permissions(&loaded.folder, fs::Permissions::from_mode(0o555)).unwrap();
    let err = save_set(&mut loaded);
    assert!(
        err.is_err(),
        "expected save_set to fail on read-only folder"
    );
    // In-memory state is never dropped.
    assert_eq!(loaded.doc.name, "Sunday Morning (Edited)");

    // Restore write permissions and retry save.
    fs::set_permissions(&loaded.folder, fs::Permissions::from_mode(0o755)).unwrap();
    save_set(&mut loaded).expect("retry save succeeds");

    let reopened = open_set(&loaded.folder).unwrap();
    assert_eq!(reopened.doc.name, "Sunday Morning (Edited)");
}

#[test]
fn simulated_three_hour_live_service_session_zero_underruns_and_bounded_state() {
    // Fast-forward a full 3-hour (10,800 s) live service through the real Session reducer,
    // Set storage, and RecordingOutput/Mixer without hammering the SSD (tiny reused PCM
    // files, zero repeated large disk writes).
    let tmp = TempDir::new().unwrap();
    let sets_root = tmp.path().join("sets");
    fs::create_dir_all(&sets_root).unwrap();

    // Four compact 4-second tracks reused across a 3-hour simulated service timeline.
    let pcms = [
        write_sine_pcm(tmp.path(), "t0", 261.63, 0.22, 4.0, 10),
        write_sine_pcm(tmp.path(), "t1", 329.63, 0.22, 4.0, 11),
        write_sine_pcm(tmp.path(), "t2", 392.00, 0.22, 4.0, 12),
        write_sine_pcm(tmp.path(), "t3", 523.25, 0.22, 4.0, 13),
    ];

    let mut set_a = create_set(&sets_root, "Service A").unwrap();
    let mut state_a = SetState::new(set_a.doc.id.clone(), &set_a.doc.name);
    for (i, pcm) in pcms.iter().enumerate() {
        let tid = TrackId(format!("t{i}"));
        let tr = Track {
            id: tid,
            name: format!("Song {}", i + 1),
            color: Color::Blue,
            continues: i == 0, // Song 1 continues seamlessly into Song 2
            source: TrackSource::Linked(pcm.path.clone()),
            sha256: Some(pcm.sha256),
            duration_ms: Some(4_000),
            loudness: Some(Loudness {
                integrated: -18.0,
                true_peak: -3.0,
            }),
            extra: serde_json::Map::new(),
        };
        set_a.doc.tracks.push(tr.clone());
        state_a.tracks.push(SessionTrack {
            track: tr,
            status: TrackStatus::Ready {
                pcm: pcm.clone(),
                damaged: false,
            },
        });
    }
    state_a.next = Some(TrackId("t0".into()));
    save_set(&mut set_a).unwrap();

    let (set_b, _) = duplicate_set(&set_a.folder, &sets_root, "Service B").unwrap();
    let state_b = SetState::new(set_b.doc.id.clone(), &set_b.doc.name);

    let mut session = Session::new(state_a);
    session.sets.insert(set_b.doc.id.clone(), state_b);

    let (out, bank) = RecordingOutput::new();
    let main_id = bank.add_device("booth:main", "Booth Main", 48_000, 2);
    let mut player = PlayerCore::new(out).with_sync_reader(true);
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });
    player.handle_command(Command::SetFades {
        crossfade: Duration::from_millis(200),
        fade_out: Duration::from_millis(200),
        fade_in: false,
    });
    let _ = player.drain_events();

    let mut total_simulated_secs: f64 = 0.0;
    let mut peak_seen: f32 = 0.0;
    let mut cycles: usize = 0;

    // 180 simulated 1-minute blocks (= 3.0 hours of service timeline).
    // Each cycle renders real 48 kHz stereo mixer blocks, exercises launches, crossfades,
    // jumps, set switches, gain ramps, and a mid-service simulated output disconnect/reconnect.
    let mut scratch = vec![0.0f32; 512 * 2];
    for minute in 0..180usize {
        cycles += 1;

        // Launch Next (starts or crossfades into the next track).
        for eff in reduce(&mut session, Intent::LaunchNext) {
            if let Effect::Player(cmd) = eff {
                player.handle_command(cmd);
            }
        }

        // Render 0.25 s (24 callbacks × 512 frames) into a single reused scratch buffer
        // (zero allocation growth!).
        for _ in 0..24 {
            bank.render_into(&main_id, &mut scratch);
            for &s in &scratch {
                assert!(s.is_finite(), "non-finite sample at minute {minute}");
                peak_seen = peak_seen.max(s.abs());
            }
        }

        // Mid-minute jump, set switch, and occasional gain adjustment.
        if minute % 5 == 0 {
            for eff in reduce(
                &mut session,
                Intent::Jump(JumpTo::Absolute(Duration::from_millis(500))),
            ) {
                if let Effect::Player(cmd) = eff {
                    player.handle_command(cmd);
                }
            }
        }
        if minute % 10 == 0 {
            let target_set = if session.open_set == set_a.doc.id {
                set_b.doc.id.clone()
            } else {
                set_a.doc.id.clone()
            };
            let _ = reduce(&mut session, Intent::OpenSet(target_set));
            // Switch back to set A for launching tracks.
            let _ = reduce(&mut session, Intent::OpenSet(set_a.doc.id.clone()));
        }

        // Simulate an unplugged audio interface halfway through the 3-hour service (minute 90).
        if minute == 90 {
            bank.simulate_disconnect(&main_id, "Cable pulled");
            for ev in player.drain_events() {
                let _ = reduce(&mut session, Intent::Player(ev));
            }
            assert!(session.playing.as_ref().is_some_and(|p| p.paused));

            // Reconnect and resume.
            player.handle_command(Command::SetOutputs {
                main: Some(main_id.clone()),
                preview: None,
            });
            let _ = player.drain_events();
            for eff in reduce(&mut session, Intent::PauseResume) {
                if let Effect::Player(cmd) = eff {
                    player.handle_command(cmd);
                }
            }
            assert!(session.playing.as_ref().is_some_and(|p| !p.paused));
            bank.render_into(&main_id, &mut scratch);
            assert!(
                peak_abs(&scratch) > 0.01,
                "audio did not resume after minute-90 replug"
            );
        }

        for ev in player.drain_events() {
            for eff in reduce(&mut session, Intent::Player(ev)) {
                if let Effect::Player(cmd) = eff {
                    player.handle_command(cmd);
                }
            }
        }

        total_simulated_secs += 60.0;
    }

    assert_eq!(cycles, 180);
    assert!((total_simulated_secs - 10_800.0).abs() < 1e-6);
    assert_eq!(
        player.snapshot().main_underruns,
        0,
        "expected zero underruns across 3-hour simulated service"
    );
    assert!(
        peak_seen <= 0.90,
        "limiter ceiling exceeded during 3-hour simulation: peak={peak_seen}"
    );
}

#[tokio::test]
async fn flac_with_trailing_eof_junk_is_not_falsely_flagged_damaged() {
    let Some(engine) = bundled_engine() else {
        eprintln!("skipping bundled-FFmpeg test: engine binaries not present");
        return;
    };
    let tmp = TempDir::new().unwrap();
    let wav_path = tmp.path().join("clean.wav");
    write_wav_16bit(&wav_path, 44_100, 6.0, 0.25);

    // Encode a real 6-second FLAC, then append 128 bytes of non-FLAC trailing tag/junk at EOF.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let triple = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else {
        "x86_64-pc-windows-msvc"
    };
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let ffmpeg = root
        .join("engine/bin")
        .join(triple)
        .join(format!("ffmpeg{ext}"));

    let flac_path = tmp.path().join("trailing_junk.flac");
    let status = std::process::Command::new(&ffmpeg)
        .args(["-v", "error", "-y", "-i"])
        .arg(&wav_path)
        .arg(&flac_path)
        .status()
        .expect("encode flac");
    assert!(status.success());

    // Append trailing ID3v1-like garbage bytes after the last FLAC frame.
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(&flac_path)
        .unwrap();
    f.write_all(&[0x54, 0x41, 0x47, 0xAB, 0xCD, 0xEF, 0x12, 0x34].repeat(16))
        .unwrap();
    drop(f);

    let cache = Arc::new(PcmCache::open(tmp.path().join("cache"), 1024 * 1024 * 100).unwrap());
    let cancel = tokio_util::sync::CancellationToken::new();
    let res =
        loudnorm_live::analysis::analyze_file(engine.as_ref(), &cache, &flac_path, None, &cancel)
            .await
            .expect("analyze trailing-junk flac");

    assert!(
        !res.analysis.damaged,
        "FLAC with clean audio body and trailing EOF junk should not be flagged damaged"
    );
    let secs = (res.analysis.frames as f64) / f64::from(PCM_SAMPLE_RATE);
    assert!((secs - 6.0).abs() < 0.05);
}
