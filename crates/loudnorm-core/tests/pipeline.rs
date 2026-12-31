//! The per-file pipeline against the real engine: output at the target for
//! every format, quality, stale tags, the peak limit, naming, cancel and
//! the §4.4 error rows the real engine can produce.
//!
//! Locally these skip (with a message) if the engine is not fetched; in CI
//! they fail instead.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::{fixtures, ok, pipe};
use loudnorm_core::engine::{Engine, FfmpegEngine};
use loudnorm_core::errors::{Action, FailureKind};
use loudnorm_core::pipeline::{self, FileEvent, FileOutcome, PipelineCtx};
use loudnorm_core::settings::{Conflict, Naming, OutputFormat, SaveLocation, Settings};
use tokio_util::sync::CancellationToken;

/// D-08: ±0.5 LU of the target, true peak ≤ ceiling + 0.1 dB.
const TOLERANCE_LU: f64 = 0.5;
const TP_SLACK: f64 = 0.1;

fn engine() -> Option<Arc<FfmpegEngine>> {
    common::engine().map(Arc::new)
}

/// Every input format the app accepts: (file name, encoder args).
const FORMATS: [(&str, &[&str]); 17] = [
    ("s16.wav", &["-c:a", "pcm_s16le"]),
    ("s24.wav", &["-c:a", "pcm_s24le"]),
    ("f32.wave", &["-c:a", "pcm_f32le", "-f", "wav"]),
    ("s16.aiff", &["-c:a", "pcm_s16be"]),
    ("s24.aif", &["-c:a", "pcm_s24be", "-f", "aiff"]),
    ("s16.aifc", &["-c:a", "pcm_s16be", "-f", "aiff"]),
    ("s16.flac", &["-c:a", "flac"]),
    ("s24.flac", &["-c:a", "flac", "-sample_fmt", "s32"]),
    ("alac.m4a", &["-c:a", "alac", "-sample_fmt", "s32p"]),
    ("mp3.mp3", &["-c:a", "libmp3lame", "-b:a", "192k"]),
    ("aac.m4a", &["-c:a", "aac", "-b:a", "160k"]),
    ("adts.aac", &["-c:a", "aac", "-b:a", "128k", "-f", "adts"]),
    ("vorbis.ogg", &["-c:a", "libvorbis", "-q:a", "5"]),
    (
        "vorbis.oga",
        &["-c:a", "libvorbis", "-b:a", "128k", "-f", "ogg"],
    ),
    ("opus.opus", &["-c:a", "libopus", "-b:a", "128k"]),
    ("opus.ogg", &["-c:a", "libopus", "-b:a", "96k", "-f", "ogg"]),
    ("wma.wma", &["-c:a", "wmav2", "-b:a", "128k"]),
];

fn pink(engine: &FfmpegEngine, dir: &Path, name: &str, args: &[&str]) -> PathBuf {
    let p = dir.join(name);
    ok(fixtures::pink_noise(engine.ffmpeg(), &p, 6.0, args));
    p
}

/// The gate's main check: every format, default settings, re-measured.
#[tokio::test(flavor = "multi_thread")]
async fn every_format_reaches_the_target_next_to_the_original() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let ctx = PipelineCtx::without_journal();
    let mut failures = Vec::new();
    for (name, args) in FORMATS {
        let input = pink(&engine, dir.path(), name, args);
        let original = fs::read(&input).unwrap();
        let src = engine.probe(&input).await.unwrap();
        let (outcome, events) = pipe::run(engine.clone(), &ctx, &input, Settings::default()).await;
        let output = pipe::done_output(&outcome);

        // Next to the original, suffix added, same extension and container.
        let (stem, ext) = name.split_once('.').unwrap();
        assert_eq!(output, dir.path().join(format!("{stem}_normalized.{ext}")));
        assert_eq!(
            fs::read(&input).unwrap(),
            original,
            "{name}: original changed"
        );
        let out = engine.probe(&output).await.unwrap();
        assert_eq!(out.codec, src.codec.replace("wmav1", "wmav2"), "{name}");
        assert_eq!(out.format_name, src.format_name, "{name}");
        assert_eq!(out.sample_rate, src.sample_rate, "{name}");
        assert_eq!(out.channels, src.channels, "{name}");

        let lossy = matches!(
            src.codec.as_str(),
            "mp3" | "aac" | "vorbis" | "opus" | "wmav2"
        );
        if lossy {
            let (s, o) = (src.bit_rate.unwrap(), out.bit_rate.unwrap());
            if o < s {
                failures.push(format!("{name}: bitrate {o} < source {s}"));
            }
        } else {
            assert_eq!(out.sample_fmt, src.sample_fmt, "{name}");
            assert_eq!(out.bits_per_sample, src.bits_per_sample, "{name}");
            assert!(!events.contains(&FileEvent::Verifying), "{name}");
        }

        let m = pipe::remeasure(&*engine, &output).await;
        let FileOutcome::Done {
            after_lufs,
            after_tp,
            before_lufs,
            after_is_estimate,
            ref warnings,
            ..
        } = outcome
        else {
            unreachable!()
        };
        assert!(warnings.is_empty(), "{name}: clean input: {warnings:?}");
        // D-34: pink noise peaks far under the ceiling, so lossy outputs are
        // not verified and show estimates; lossless ones are exact.
        // Vorbis is always verified (see `EncodePlan::always_verify`).
        assert_eq!(after_is_estimate, lossy && src.codec != "vorbis", "{name}");
        assert_eq!(
            events.contains(&FileEvent::Verifying),
            lossy && !after_is_estimate,
            "{name}"
        );
        eprintln!(
            "{name}: before {before_lufs:.2}, after {after_lufs:.2} / {after_tp:.2}, \
             re-measured {:.2} / {:.2}",
            m.input_i, m.input_tp
        );
        if (m.input_i - -14.0).abs() > TOLERANCE_LU || m.input_tp > -1.0 + TP_SLACK {
            failures.push(format!(
                "{name}: re-measured {:.2} LUFS / {:.2} dBTP",
                m.input_i, m.input_tp
            ));
        }
        // The shown values match the file: exactly for lossless outputs,
        // within the lossy drift D-34 allows for estimates.
        let (di, dtp) = if after_is_estimate {
            (0.5, 1.0)
        } else {
            (0.05, 0.05)
        };
        if (m.input_i - after_lufs).abs() > di || (m.input_tp - after_tp).abs() > dtp {
            failures.push(format!(
                "{name}: shown {after_lufs:.2}/{after_tp:.2}, file {:.2}/{:.2}",
                m.input_i, m.input_tp
            ));
        }
        assert!(pipe::partials(dir.path()).is_empty(), "{name}");
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn events_come_in_order() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = pink(&engine, dir.path(), "a.flac", &["-c:a", "flac"]);
    let (outcome, events) = pipe::run(
        engine,
        &PipelineCtx::without_journal(),
        &input,
        Settings::default(),
    )
    .await;
    pipe::done_output(&outcome);
    assert_eq!(events[0], FileEvent::Checking);
    assert_eq!(events[1], FileEvent::Measuring);
    let pct: Vec<f32> = events[2..]
        .iter()
        .map(|e| match e {
            FileEvent::Normalizing(p) => *p,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(pct.first(), Some(&0.0));
    assert_eq!(pct.last(), Some(&100.0));
    assert!(pct.windows(2).all(|w| w[0] <= w[1]), "{pct:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn forced_lossless_writes_flac_at_the_source_depth() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        output_format: OutputFormat::Lossless,
        ..Settings::default()
    };
    let ctx = PipelineCtx::without_journal();
    for (name, args, bits) in [
        ("a.wav", &["-c:a", "pcm_s16le"][..], 16),
        ("b.aiff", &["-c:a", "pcm_s24be"], 24),
        ("c.wav", &["-c:a", "pcm_f32le"], 24),
        ("d.mp3", &["-c:a", "libmp3lame", "-b:a", "128k"], 24),
        ("e.opus", &["-c:a", "libopus"], 24),
    ] {
        let input = pink(&engine, dir.path(), name, args);
        let (outcome, _) = pipe::run(engine.clone(), &ctx, &input, settings.clone()).await;
        let output = pipe::done_output(&outcome);
        let stem = name.split('.').next().unwrap();
        assert_eq!(output, dir.path().join(format!("{stem}_normalized.flac")));
        let p = engine.probe(&output).await.unwrap();
        assert_eq!((p.codec.as_str(), p.format_name.as_str()), ("flac", "flac"));
        assert_eq!(p.bits_per_sample, Some(bits), "{name}");
        let m = pipe::remeasure(&*engine, &output).await;
        assert!(
            (m.input_i + 14.0).abs() <= TOLERANCE_LU,
            "{name} {}",
            m.input_i
        );
        assert!(m.input_tp <= -1.0 + TP_SLACK, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_gain_tags_are_dropped_and_others_kept() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let tags = [
        "-metadata",
        "title=Song",
        "-metadata",
        "artist=Someone",
        "-metadata",
        "REPLAYGAIN_TRACK_GAIN=-3.5 dB",
        "-metadata",
        "REPLAYGAIN_TRACK_PEAK=0.98",
        "-metadata",
        "R128_TRACK_GAIN=-512",
    ];
    let ctx = PipelineCtx::without_journal();
    for (name, codec) in [
        ("t.mp3", &["-c:a", "libmp3lame"][..]),
        ("t.flac", &["-c:a", "flac"]),
        ("t.ogg", &["-c:a", "libvorbis"]),
        ("t.opus", &["-c:a", "libopus"]),
        ("t.wma", &["-c:a", "wmav2"]),
    ] {
        let args: Vec<&str> = codec.iter().chain(tags.iter()).copied().collect();
        let input = pink(&engine, dir.path(), name, &args);
        let src = engine.probe(&input).await.unwrap();
        let all_src: Vec<_> = src.format_tags.iter().chain(&src.stream_tags).collect();
        assert!(
            all_src
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("R128_TRACK_GAIN")),
            "{name}: fixture carries the tag: {all_src:?}"
        );
        let (outcome, _) = pipe::run(engine.clone(), &ctx, &input, Settings::default()).await;
        let out = engine.probe(&pipe::done_output(&outcome)).await.unwrap();
        let all: Vec<_> = out.format_tags.iter().chain(&out.stream_tags).collect();
        let has = |key: &str| all.iter().any(|(k, _)| k.eq_ignore_ascii_case(key));
        assert!(!has("REPLAYGAIN_TRACK_GAIN"), "{name}: {all:?}");
        assert!(!has("REPLAYGAIN_TRACK_PEAK"), "{name}: {all:?}");
        assert!(!has("R128_TRACK_GAIN"), "{name}: {all:?}");
        let value = |key: &str| {
            all.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(value("title"), Some("Song"), "{name}: {all:?}");
        assert_eq!(value("artist"), Some("Someone"), "{name}: {all:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn quiet_peaky_input_is_limited_by_the_peak() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("speech.wav");
    ok(fixtures::speech_like(engine.ffmpeg(), &input, 20.0));
    let (outcome, _) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &input,
        Settings::default(),
    )
    .await;
    let FileOutcome::Done {
        after_lufs,
        after_tp,
        limited_by_peak,
        output,
        ..
    } = outcome
    else {
        panic!("{outcome:?}")
    };
    assert!(limited_by_peak);
    assert!(after_lufs < -14.5, "quieter than the target: {after_lufs}");
    let m = pipe::remeasure(&*engine, &output).await;
    assert!((m.input_i - after_lufs).abs() <= TOLERANCE_LU, "{m:?}");
    assert!(m.input_tp <= -1.0 + TP_SLACK);
    assert!((after_tp - -1.1).abs() < 0.01);
}

// ---------------------------------------------------------------------------
// §4.4 rows the real engine produces.

fn assert_failed(o: &FileOutcome, kind: FailureKind) -> &loudnorm_core::errors::Failure {
    match o {
        FileOutcome::Failed(f) => {
            assert_eq!(f.kind, kind, "{f:?}");
            assert_eq!(f.message, kind.message());
            assert!(!f.detail.is_empty());
            f
        }
        other => panic!("expected {kind:?}, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_deleted_after_queueing_is_missing() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = pink(&engine, dir.path(), "gone.wav", &["-c:a", "pcm_s16le"]);
    let job = pipe::job(&input, Settings::default());
    fs::remove_file(&input).unwrap();
    let o = pipeline::run(
        job,
        engine,
        &PipelineCtx::without_journal(),
        CancellationToken::new(),
        |_| {},
    )
    .await;
    let f = assert_failed(&o, FailureKind::Missing);
    assert_eq!(f.message, "File was moved or deleted");
    assert_eq!(f.action(), Action::Retry);
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_and_corrupt_files_are_unreadable() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let ctx = PipelineCtx::without_journal();
    let empty = dir.path().join("empty.wav");
    ok(fixtures::zero_byte(&empty));
    let truncated = dir.path().join("truncated.m4a");
    ok(fixtures::truncated(engine.ffmpeg(), &truncated));
    let garbage = dir.path().join("garbage.mp3");
    fs::write(&garbage, vec![0x5au8; 64 * 1024]).unwrap();
    let image = dir.path().join("no-audio.wav");
    fs::write(&image, b"RIFF\x04\x00\x00\x00WAVE").unwrap();
    for input in [&empty, &truncated, &garbage, &image] {
        let (o, events) = pipe::run(engine.clone(), &ctx, input, Settings::default()).await;
        let f = assert_failed(&o, FailureKind::Unreadable);
        assert_eq!(f.message, "Can't read this file");
        assert_eq!(f.action(), Action::Retry);
        assert!(!events.contains(&FileEvent::Measuring), "{f:?}");
        eprintln!(
            "{}: {}",
            input.display(),
            f.detail.lines().next().unwrap_or("")
        );
    }
    assert!(pipe::partials(dir.path()).is_empty());
}

#[cfg(unix)]
fn is_root() -> bool {
    // Root ignores file permissions, so permission tests cannot fail there.
    fs::read_to_string("/proc/self/status")
        .map(|s| {
            s.lines()
                .any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(1) == Some("0"))
        })
        .unwrap_or(false)
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_file_without_read_permission_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;
    let Some(engine) = engine() else { return };
    if is_root() {
        eprintln!("SKIPPING: running as root");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = pink(&engine, dir.path(), "locked.wav", &["-c:a", "pcm_s16le"]);
    fs::set_permissions(&input, fs::Permissions::from_mode(0o000)).unwrap();
    let (o, _) = pipe::run(
        engine,
        &PipelineCtx::without_journal(),
        &input,
        Settings::default(),
    )
    .await;
    fs::set_permissions(&input, fs::Permissions::from_mode(0o644)).unwrap();
    assert_failed(&o, FailureKind::Unreadable);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unwritable_output_folder_is_reported_before_processing() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = pink(&engine, dir.path(), "a.wav", &["-c:a", "pcm_s16le"]);
    let ctx = PipelineCtx::without_journal();

    let mut folders: Vec<PathBuf> = vec![
        dir.path().join("does-not-exist"),
        // A file where the folder should be.
        input.clone(),
    ];
    #[cfg(unix)]
    let read_only = {
        use std::os::unix::fs::PermissionsExt;
        let ro = dir.path().join("read-only");
        fs::create_dir(&ro).unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
        if !is_root() {
            folders.push(ro.clone());
        }
        ro
    };
    for folder in folders {
        let settings = Settings {
            save_location: SaveLocation::Folder(folder.clone()),
            ..Settings::default()
        };
        let (o, events) = pipe::run(engine.clone(), &ctx, &input, settings).await;
        let f = assert_failed(&o, FailureKind::OutputNotWritable);
        assert_eq!(f.message, "Can't write to output folder");
        assert_eq!(f.action(), Action::OpenSettings);
        assert_eq!(
            events,
            [FileEvent::Checking],
            "{}: no processing",
            folder.display()
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn too_little_free_space_is_disk_full_before_processing() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = pink(&engine, dir.path(), "a.wav", &["-c:a", "pcm_s16le"]);
    // 6 s of 16-bit stereo 48 kHz is 1.15 MB; with the margin it needs
    // about 11.3 MB.
    let ctx = PipelineCtx::without_journal().with_free_space(Arc::new(|_| Ok(11_000_000)));
    let (o, events) = pipe::run(engine.clone(), &ctx, &input, Settings::default()).await;
    let f = assert_failed(&o, FailureKind::DiskFull);
    assert_eq!(f.message, "Not enough disk space");
    assert_eq!(f.action(), Action::Retry);
    assert!(!events.contains(&FileEvent::Measuring));
    let ctx = PipelineCtx::without_journal().with_free_space(Arc::new(|_| Ok(11_400_000)));
    let (o, _) = pipe::run(engine, &ctx, &input, Settings::default()).await;
    pipe::done_output(&o);
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_input_is_other_with_an_explanation() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("silence.wav");
    ok(fixtures::silence(engine.ffmpeg(), &input, 3.0));
    let (o, _) = pipe::run(
        engine,
        &PipelineCtx::without_journal(),
        &input,
        Settings::default(),
    )
    .await;
    let f = assert_failed(&o, FailureKind::Other);
    assert_eq!(f.message, "Processing failed");
    assert_eq!(f.action(), Action::RetryWithDetails);
    assert!(f.detail.contains("silent"), "{}", f.detail);
    assert!(pipe::partials(dir.path()).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_engine_is_escalated_not_a_row_failure() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("a.wav");
    fs::write(&input, b"RIFF....WAVEfmt ").unwrap();
    let engine = Arc::new(FfmpegEngine::in_dir(&dir.path().join("no-engine-here")));
    let (o, _) = pipe::run(
        engine,
        &PipelineCtx::without_journal(),
        &input,
        Settings::default(),
    )
    .await;
    assert!(
        matches!(o, FileOutcome::EngineBroken(ref d) if !d.is_empty()),
        "{o:?}"
    );
}

// ---------------------------------------------------------------------------
// Cancel.

/// Long enough that cancelling 0.3 s into a pass interrupts it.
const LONG_SECS: f64 = 11.0 * 60.0;

async fn cancel_at(
    engine: Arc<FfmpegEngine>,
    input: &Path,
    settings: Settings,
    when: FileEvent,
) -> FileOutcome {
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let mut fired = false;
    pipeline::run(
        pipe::job(input, settings),
        engine,
        &PipelineCtx::without_journal(),
        cancel,
        move |e| {
            let hit = match (e, when) {
                (FileEvent::Normalizing(_), FileEvent::Normalizing(_)) => true,
                (a, b) => a == b,
            };
            if hit && !fired {
                fired = true;
                let t = trigger.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    t.cancel();
                });
            }
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_during_measure_or_normalize_leaves_no_partial_file() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("long.flac");
    ok(fixtures::long_tone(engine.ffmpeg(), &input, LONG_SECS));
    for when in [FileEvent::Measuring, FileEvent::Normalizing(0.0)] {
        let start = std::time::Instant::now();
        let o = cancel_at(engine.clone(), &input, Settings::default(), when).await;
        assert_eq!(o, FileOutcome::Cancelled, "{when:?}");
        assert!(start.elapsed() < Duration::from_secs(60));
        assert_eq!(
            pipe::partials(dir.path()),
            Vec::<PathBuf>::new(),
            "{when:?}"
        );
        assert!(!dir.path().join("long_normalized.flac").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn overwrite_original_is_atomic_and_survives_a_cancel() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        naming: Naming::OverwriteOriginal,
        ..Settings::default()
    };
    // Cancelled: the original is byte-for-byte intact.
    let long = dir.path().join("long.flac");
    ok(fixtures::long_tone(engine.ffmpeg(), &long, LONG_SECS));
    let before = fs::read(&long).unwrap();
    let o = cancel_at(
        engine.clone(),
        &long,
        settings.clone(),
        FileEvent::Normalizing(0.0),
    )
    .await;
    assert_eq!(o, FileOutcome::Cancelled);
    assert_eq!(fs::read(&long).unwrap(), before);
    assert!(pipe::partials(dir.path()).is_empty());

    // Done: the original is replaced in place, and nothing else is written.
    let input = pink(&engine, dir.path(), "song.mp3", &["-c:a", "libmp3lame"]);
    let before = fs::read(&input).unwrap();
    let (o, _) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &input,
        settings,
    )
    .await;
    assert_eq!(pipe::done_output(&o), input);
    assert_ne!(fs::read(&input).unwrap(), before);
    let m = pipe::remeasure(&*engine, &input).await;
    assert!((m.input_i + 14.0).abs() <= TOLERANCE_LU);
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["long.flac", "song.mp3"]);
}

// ---------------------------------------------------------------------------
// Naming.

#[tokio::test(flavor = "multi_thread")]
async fn conflicts_counter_overwrite_and_skip() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = pink(&engine, dir.path(), "a.wav", &["-c:a", "pcm_s16le"]);
    let ctx = PipelineCtx::without_journal();
    let existing = dir.path().join("a_normalized.wav");
    fs::write(&existing, b"existing").unwrap();

    let with = |on_conflict| Settings {
        on_conflict,
        ..Settings::default()
    };
    let (o, _) = pipe::run(
        engine.clone(),
        &ctx,
        &input,
        with(Conflict::RenameWithCounter),
    )
    .await;
    assert_eq!(
        pipe::done_output(&o),
        dir.path().join("a_normalized (2).wav")
    );
    let (o, _) = pipe::run(
        engine.clone(),
        &ctx,
        &input,
        with(Conflict::RenameWithCounter),
    )
    .await;
    assert_eq!(
        pipe::done_output(&o),
        dir.path().join("a_normalized (3).wav")
    );
    assert_eq!(fs::read(&existing).unwrap(), b"existing");

    let (o, _) = pipe::run(engine.clone(), &ctx, &input, with(Conflict::Skip)).await;
    assert!(matches!(o, FileOutcome::Skipped { .. }), "{o:?}");
    assert_eq!(fs::read(&existing).unwrap(), b"existing");

    let (o, _) = pipe::run(engine.clone(), &ctx, &input, with(Conflict::Overwrite)).await;
    assert_eq!(pipe::done_output(&o), existing);
    assert_ne!(fs::read(&existing).unwrap(), b"existing");
    assert!(pipe::partials(dir.path()).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_jobs_never_pick_the_same_name() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = pink(&engine, dir.path(), "a.wav", &["-c:a", "pcm_s16le"]);
    let b = pink(&engine, dir.path(), "a.mp3", &["-c:a", "libmp3lame"]);
    let c = pink(&engine, dir.path(), "a.ogg", &["-c:a", "libvorbis"]);
    let settings = Settings {
        output_format: OutputFormat::Lossless,
        ..Settings::default()
    };
    for conflict in [Conflict::RenameWithCounter, Conflict::Overwrite] {
        let sub = dir.path().join(format!("{conflict:?}"));
        fs::create_dir(&sub).unwrap();
        let settings = Settings {
            on_conflict: conflict,
            save_location: SaveLocation::Folder(sub.clone()),
            ..settings.clone()
        };
        let ctx = PipelineCtx::without_journal();
        let (x, y, z) = tokio::join!(
            pipe::run(engine.clone(), &ctx, &a, settings.clone()),
            pipe::run(engine.clone(), &ctx, &b, settings.clone()),
            pipe::run(engine.clone(), &ctx, &c, settings.clone()),
        );
        let mut outs = vec![
            pipe::done_output(&x.0),
            pipe::done_output(&y.0),
            pipe::done_output(&z.0),
        ];
        outs.sort();
        assert_eq!(
            outs,
            [
                sub.join("a_normalized (2).flac"),
                sub.join("a_normalized (3).flac"),
                sub.join("a_normalized.flac"),
            ],
            "{conflict:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn fixed_folder_custom_suffix_and_extension_change() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let out_dir = dir.path().join("out");
    fs::create_dir(&out_dir).unwrap();
    let input = pink(&engine, dir.path(), "Track.MP3", &["-c:a", "libmp3lame"]);
    let ctx = PipelineCtx::without_journal();
    let settings = Settings {
        save_location: SaveLocation::Folder(out_dir.clone()),
        naming: Naming::Suffix(" - loud".into()),
        ..Settings::default()
    };
    let (o, _) = pipe::run(engine.clone(), &ctx, &input, settings.clone()).await;
    assert_eq!(pipe::done_output(&o), out_dir.join("Track - loud.MP3"));
    let lossless = Settings {
        output_format: OutputFormat::Lossless,
        ..settings
    };
    let (o, _) = pipe::run(engine.clone(), &ctx, &input, lossless).await;
    assert_eq!(pipe::done_output(&o), out_dir.join("Track - loud.flac"));

    // A raw, invalid suffix is never trusted: sanitized back to the default.
    let bad = Settings {
        naming: Naming::Suffix("/../evil".into()),
        ..Settings::default()
    };
    let (o, _) = pipe::run(engine.clone(), &ctx, &input, bad).await;
    assert_eq!(
        pipe::done_output(&o),
        dir.path().join("Track_normalized.MP3")
    );

    // Overwrite-original with a format change keeps the original and writes
    // the new format next to it.
    let ow = Settings {
        naming: Naming::OverwriteOriginal,
        output_format: OutputFormat::Lossless,
        ..Settings::default()
    };
    let before = fs::read(&input).unwrap();
    let (o, _) = pipe::run(engine, &ctx, &input, ow).await;
    assert_eq!(pipe::done_output(&o), dir.path().join("Track.flac"));
    assert_eq!(fs::read(&input).unwrap(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn unusual_file_names_work() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let ctx = PipelineCtx::without_journal();
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut names: Vec<std::ffi::OsString> = [
        "with spaces  and  more.wav",
        "日本語の曲.wav",
        "música ñ.wav",
        "emoji 🎵🔊.wav",
        "punct !#$%&'()+,;=@[]^`{}~.wav",
        "-starts-with-dash.wav",
        "two.dots.in.name.wav",
    ]
    .iter()
    .map(Into::into)
    .collect();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStringExt;
        names.push(std::ffi::OsString::from_vec(b"latin1 caf\xe9.wav".to_vec()));
    }
    for name in names {
        let input = dir.path().join(&name);
        ok(fixtures::pink_noise(
            engine.ffmpeg(),
            &input,
            2.0,
            &["-c:a", "pcm_s16le"],
        ));
        let (o, _) = pipe::run(engine.clone(), &ctx, &input, Settings::default()).await;
        let output = pipe::done_output(&o);
        let mut want = Path::new(&name).file_stem().unwrap().to_owned();
        want.push("_normalized.wav");
        assert_eq!(output, dir.path().join(want), "{name:?}");
        assert!(output.is_file());
    }
    assert!(pipe::partials(dir.path()).is_empty());
}

/// Decision 9: the job uses the snapshot taken when it was created.
#[tokio::test(flavor = "multi_thread")]
async fn the_settings_snapshot_is_honoured() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = pink(&engine, dir.path(), "a.wav", &["-c:a", "pcm_s16le"]);
    let mut current = Settings {
        target: loudnorm_core::settings::Target::Broadcast,
        ..Settings::default()
    };
    let job = pipe::job(&input, current.clone());
    // The user changes settings after the drop.
    current.target = loudnorm_core::settings::Target::Streaming;
    current.naming = Naming::Suffix("_changed".into());
    current.output_format = OutputFormat::Lossless;
    drop(current);
    let o = pipeline::run(
        job,
        engine.clone(),
        &PipelineCtx::without_journal(),
        CancellationToken::new(),
        |_| {},
    )
    .await;
    let output = pipe::done_output(&o);
    assert_eq!(output, dir.path().join("a_normalized.wav"));
    let m = pipe::remeasure(&*engine, &output).await;
    assert!((m.input_i - -23.0).abs() <= TOLERANCE_LU, "{}", m.input_i);
}

/// Item from the P3 review: a codec the engine cannot decode, inside a
/// supported extension, is "can't read", not "processing failed".
#[tokio::test(flavor = "multi_thread")]
async fn an_undecodable_codec_is_unreadable() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    // A WAV header for MS ADPCM (format 2), which the engine has no decoder
    // for, followed by silence.
    let mut fmt = Vec::new();
    for v in [2u16, 1] {
        fmt.extend_from_slice(&v.to_le_bytes());
    }
    fmt.extend_from_slice(&8000u32.to_le_bytes());
    fmt.extend_from_slice(&4096u32.to_le_bytes());
    for v in [256u16, 4, 32] {
        fmt.extend_from_slice(&v.to_le_bytes());
    }
    fmt.extend_from_slice(&[0u8; 32]);
    let data = vec![0u8; 4000];
    let mut body = b"WAVEfmt ".to_vec();
    body.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    body.extend_from_slice(&fmt);
    body.extend_from_slice(b"data");
    body.extend_from_slice(&(data.len() as u32).to_le_bytes());
    body.extend_from_slice(&data);
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&(body.len() as u32).to_le_bytes());
    file.extend_from_slice(&body);
    let input = dir.path().join("adpcm.wav");
    fs::write(&input, file).unwrap();
    let (o, _) = pipe::run(
        engine,
        &PipelineCtx::without_journal(),
        &input,
        Settings::default(),
    )
    .await;
    let f = assert_failed(&o, FailureKind::Unreadable);
    assert!(f.detail.contains("no decoder"), "{}", f.detail);
}

/// A file damaged in the middle: ffmpeg skips the damage and exits 0. The
/// copy is made with a warning; the original is never replaced by it.
#[tokio::test(flavor = "multi_thread")]
async fn mid_stream_damage_warns_and_never_replaces_the_original() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = pink(&engine, dir.path(), "damaged.flac", &["-c:a", "flac"]);
    let mut bytes = fs::read(&input).unwrap();
    let third = bytes.len() / 3;
    for (i, b) in bytes[third..third + 4000].iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(97).wrapping_add(13);
    }
    fs::write(&input, &bytes).unwrap();
    let ctx = PipelineCtx::without_journal();

    let (o, _) = pipe::run(engine.clone(), &ctx, &input, Settings::default()).await;
    let FileOutcome::Done { warnings, .. } = &o else {
        panic!("{o:?}")
    };
    assert_eq!(warnings.len(), 1, "{warnings:?}");

    let ow = Settings {
        naming: Naming::OverwriteOriginal,
        ..Settings::default()
    };
    let (o, _) = pipe::run(engine, &ctx, &input, ow).await;
    assert_failed(&o, FailureKind::Unreadable);
    assert_eq!(
        fs::read(&input).unwrap(),
        bytes,
        "the original is untouched"
    );
    assert!(pipe::partials(dir.path()).is_empty());
}

/// Deterministic noise for the damage cases.
fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

/// P6 and its review: decoder errors from data **after** the audio no
/// longer stop overwrite-original, but only when the audio decoded to the
/// length the file declares and had no error before its last half second.
/// Files cut short or damaged over a long stretch are refused, byte for
/// byte untouched.
#[tokio::test(flavor = "multi_thread")]
async fn overwrite_original_tolerates_junk_after_the_audio_only() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let ctx = PipelineCtx::without_journal();
    let ow = Settings {
        naming: Naming::OverwriteOriginal,
        ..Settings::default()
    };
    let mp3 = pink(
        &engine,
        dir.path(),
        "src.mp3",
        &["-c:a", "libmp3lame", "-b:a", "192k"],
    );
    let flac = pink(&engine, dir.path(), "src.flac", &["-c:a", "flac"]);
    let (mp3_bytes, flac_bytes) = (fs::read(&mp3).unwrap(), fs::read(&flac).unwrap());
    let declared = engine.probe(&mp3).await.unwrap().duration.unwrap();
    let mut id3v1 = b"TAG".to_vec();
    id3v1.resize(128, b' ');
    let lyrics3 = b"LYRICSBEGININD00003110EAL00004some000027LYRICS200".to_vec();
    let text = b"some trailing text\n".repeat(50);

    // Healthy files with junk appended: replaced, at the declared length.
    let healthy: Vec<(&str, &[u8], Vec<u8>)> = vec![
        ("mp3 zeros.mp3", &mp3_bytes, vec![0u8; 20_000]),
        (
            "mp3 lyrics3 id3v1.mp3",
            &mp3_bytes,
            [lyrics3, id3v1.clone()].concat(),
        ),
        ("mp3 text.mp3", &mp3_bytes, text),
        ("mp3 2 MB zeros.mp3", &mp3_bytes, vec![0u8; 2_000_000]),
        ("mp3 500 KB random.mp3", &mp3_bytes, noise(500_000, 7)),
        ("flac zeros.flac", &flac_bytes, vec![0u8; 20_000]),
        ("flac id3v1.flac", &flac_bytes, id3v1),
        ("flac 2 MB zeros.flac", &flac_bytes, vec![0u8; 2_000_000]),
        ("flac 500 KB random.flac", &flac_bytes, noise(500_000, 9)),
    ];
    for (name, audio, tail) in healthy {
        let input = dir.path().join(name);
        fs::write(&input, [audio, &tail[..]].concat()).unwrap();
        let m = engine
            .measure(&input, &common::STREAMING, &CancellationToken::new())
            .await
            .unwrap();
        assert!(m.decode_errors > 0, "{name}: the junk is noticed");
        assert!(m.decode_errors_tail_only, "{name}: only after the audio");
        let (o, _) = pipe::run(engine.clone(), &ctx, &input, ow.clone()).await;
        let FileOutcome::Done {
            output, warnings, ..
        } = &o
        else {
            panic!("{name}: {o:?}")
        };
        assert_eq!(output, &input, "{name}: replaced in place");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("after the end of its audio")),
            "{name}: {warnings:?}"
        );
        let out = engine.probe(&input).await.unwrap();
        let len = out.duration.unwrap();
        assert!(
            (len - declared).abs() < 0.1,
            "{name}: {len} s, the source declares {declared} s (no junk in the output)"
        );
        let after = pipe::remeasure(&*engine, &input).await;
        assert!(
            (after.input_i + 14.0).abs() <= TOLERANCE_LU,
            "{name}: {}",
            after.input_i
        );
    }

    // Damaged audio: refused, the original byte-identical.
    let half = mp3_bytes.len() / 2;
    let flac_tenth = flac_bytes.len() * 9 / 10;
    let near_end = mp3_bytes.len() - 60_000;
    let damaged: Vec<(&str, Vec<u8>)> = vec![
        (
            "flac cut at 50%.flac",
            flac_bytes[..flac_bytes.len() / 2].to_vec(),
        ),
        (
            "mp3 last half zeros.mp3",
            [&mp3_bytes[..half], &vec![0u8; mp3_bytes.len() - half][..]].concat(),
        ),
        (
            "mp3 last half random.mp3",
            [&mp3_bytes[..half], &noise(mp3_bytes.len() - half, 3)[..]].concat(),
        ),
        (
            "flac last 10% random.flac",
            [
                &flac_bytes[..flac_tenth],
                &noise(flac_bytes.len() - flac_tenth, 5)[..],
            ]
            .concat(),
        ),
        ("mp3 damaged 2.5 s before the end.mp3", {
            let mut b = mp3_bytes.clone();
            b[near_end..near_end + 2000].fill(0xff);
            b
        }),
    ];
    for (name, bytes) in damaged {
        let input = dir.path().join(name);
        fs::write(&input, &bytes).unwrap();
        let m = engine
            .measure(&input, &common::STREAMING, &CancellationToken::new())
            .await
            .unwrap();
        assert!(
            m.decode_errors > 0 && !m.decode_errors_tail_only,
            "{name}: {m:?}"
        );
        let (o, _) = pipe::run(engine.clone(), &ctx, &input, ow.clone()).await;
        assert_failed(&o, FailureKind::Unreadable);
        assert_eq!(
            fs::read(&input).unwrap(),
            bytes,
            "{name}: the original is untouched"
        );
    }
    assert!(pipe::partials(dir.path()).is_empty());
}

/// P6: a quality-10 Vorbis source is re-encoded at quality 10, not at
/// `-b:a 400k` (which libvorbis turns into about quality 9.5): the copy is
/// not lower quality, and its bitrate stays within 1 % of the source.
#[tokio::test(flavor = "multi_thread")]
async fn a_quality_10_vorbis_source_keeps_its_bitrate() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = pink(
        &engine,
        dir.path(),
        "q10.ogg",
        &["-c:a", "libvorbis", "-q:a", "10"],
    );
    let src = engine.probe(&input).await.unwrap();
    let (o, _) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &input,
        Settings::default(),
    )
    .await;
    let out = engine.probe(&pipe::done_output(&o)).await.unwrap();
    let (a, b) = (src.bit_rate.unwrap(), out.bit_rate.unwrap());
    assert!(b * 100 >= a * 99, "source {a} bit/s, copy {b} bit/s");
}

/// P6 review, round 2: overwrite-original and formats whose length is not
/// in a header the end of the file can change. A file that decodes
/// shorter than its header says is refused even with no decoder error; a
/// format without such a header (ADTS, Ogg, Opus, WMA) never has its
/// decoder errors tolerated. Junk after a WAV's `data` chunk is harmless.
#[tokio::test(flavor = "multi_thread")]
async fn overwrite_original_refuses_short_files_and_untolerated_formats() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let ctx = PipelineCtx::without_journal();
    let ow = Settings {
        naming: Naming::OverwriteOriginal,
        ..Settings::default()
    };
    let src = |name: &str, args: &[&str]| fs::read(pink(&engine, dir.path(), name, args)).unwrap();
    let wav = src("src.wav", &["-c:a", "pcm_s16le"]);
    let aiff = src("src.aiff", &["-c:a", "pcm_s16be"]);
    let adts = src("src.aac", &["-c:a", "aac", "-b:a", "160k", "-f", "adts"]);
    let m4a = src(
        "src.m4a",
        &["-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart"],
    );
    let ogg = src("src.ogg", &["-c:a", "libvorbis", "-b:a", "160k"]);
    let opus = src("src.opus", &["-c:a", "libopus", "-b:a", "128k"]);
    let wma = src("src.wma", &["-c:a", "wmav2", "-b:a", "128k"]);
    let cut = |b: &[u8], pct: usize| b[..b.len() * pct / 100].to_vec();
    // A WAV cut on a sample boundary: no decoder error at all.
    let header = wav.len() - (wav.len() - 44) / 4 * 4;
    let wav_clean_cut = wav[..header + (wav.len() - header) / 2 / 4 * 4].to_vec();

    let refused: Vec<(&str, Vec<u8>)> = vec![
        ("wav cut 31%.wav", cut(&wav, 31)),
        ("wav cut 50%.wav", cut(&wav, 50)),
        ("wav cut 73%.wav", cut(&wav, 73)),
        ("wav cut on a sample.wav", wav_clean_cut.clone()),
        ("aiff cut 50%.aiff", cut(&aiff, 50)),
        ("m4a cut 50%.m4a", cut(&m4a, 50)),
        ("adts cut 31%.aac", cut(&adts, 31)),
        ("adts cut 50%.aac", cut(&adts, 50)),
    ];
    for (name, bytes) in refused {
        let input = dir.path().join(name);
        fs::write(&input, &bytes).unwrap();
        let m = engine
            .measure(&input, &common::STREAMING, &CancellationToken::new())
            .await
            .unwrap();
        eprintln!(
            "{name}: decode errors {}, tail-only {}, decoded {:?} s",
            m.decode_errors, m.decode_errors_tail_only, m.decoded_secs
        );
        let (o, _) = pipe::run(engine.clone(), &ctx, &input, ow.clone()).await;
        assert_failed(&o, FailureKind::Unreadable);
        assert_eq!(
            fs::read(&input).unwrap(),
            bytes,
            "{name}: the original is untouched"
        );
    }

    // No length header: decoder errors are never tolerated. (Random bytes
    // after an Ogg or ASF stream often give no decoder error at all: the
    // demuxer skips them. Then the file decodes like a clean one and is
    // processed as before P6, at its full length.)
    let untolerated: Vec<(&str, Vec<u8>)> = vec![
        ("ogg junk.ogg", [&ogg[..], &noise(200_000, 11)[..]].concat()),
        (
            "ogg zeros.ogg",
            [&ogg[..], &vec![0u8; 200_000][..]].concat(),
        ),
        (
            "opus junk.opus",
            [&opus[..], &noise(200_000, 13)[..]].concat(),
        ),
        ("wma junk.wma", [&wma[..], &noise(200_000, 17)[..]].concat()),
        (
            "adts junk.aac",
            [&adts[..], &noise(200_000, 23)[..]].concat(),
        ),
    ];
    for (name, bytes) in untolerated {
        let input = dir.path().join(name);
        fs::write(&input, &bytes).unwrap();
        let m = engine
            .measure(&input, &common::STREAMING, &CancellationToken::new())
            .await
            .unwrap();
        eprintln!(
            "{name}: decode errors {}, tail-only {}, decoded {:?} s",
            m.decode_errors, m.decode_errors_tail_only, m.decoded_secs
        );
        assert!(!m.decode_errors_tail_only, "{name}: no length header");
        let (o, _) = pipe::run(engine.clone(), &ctx, &input, ow.clone()).await;
        if m.decode_errors > 0 {
            assert_failed(&o, FailureKind::Unreadable);
            assert_eq!(fs::read(&input).unwrap(), bytes, "{name}: untouched");
        } else {
            assert_eq!(pipe::done_output(&o), input, "{name}");
            let len = engine.probe(&input).await.unwrap().duration.unwrap();
            assert!((len - 6.0).abs() < 0.1, "{name}: {len} s");
        }
    }

    // Junk after the data chunk is outside the audio: replaced, full length.
    let input = dir.path().join("wav junk.wav");
    fs::write(&input, [&wav[..], &noise(200_000, 19)[..]].concat()).unwrap();
    let (o, _) = pipe::run(engine.clone(), &ctx, &input, ow.clone()).await;
    assert_eq!(pipe::done_output(&o), input);
    let len = engine.probe(&input).await.unwrap().duration.unwrap();
    assert!((len - 6.0).abs() < 0.05, "{len}");

    // Outside overwrite mode a short file is processed, with a warning.
    let input = dir.path().join("short copy.wav");
    fs::write(&input, &wav_clean_cut).unwrap();
    let (o, _) = pipe::run(engine.clone(), &ctx, &input, Settings::default()).await;
    let FileOutcome::Done { warnings, .. } = &o else {
        panic!("{o:?}")
    };
    assert!(
        warnings.iter().any(|w| w.contains("but its header says")),
        "{warnings:?}"
    );
    assert!(pipe::partials(dir.path()).is_empty());
}
