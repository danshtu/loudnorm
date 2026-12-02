//! The pipeline against a fake engine: failure injection for the §4.4 rows
//! a real engine cannot produce on demand, the D-32 correction limits, and
//! cleanup on every non-success path. Needs no engine binaries.

mod common;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use common::fake::{self, FakeEngine};
use common::pipe;
use loudnorm_core::engine::EngineError;
use loudnorm_core::errors::{Action, Failure, FailureKind};
use loudnorm_core::journal::Journal;
use loudnorm_core::pipeline::{self, FileEvent, FileOutcome, PipelineCtx};
use loudnorm_core::settings::Settings;
use tokio_util::sync::CancellationToken;

fn input(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, b"not really audio, the fake engine does not care").unwrap();
    p
}

fn failed(o: &FileOutcome) -> &Failure {
    match o {
        FileOutcome::Failed(f) => f,
        other => panic!("expected Failed, got {other:?}"),
    }
}

fn no_leftovers(dir: &Path) {
    assert_eq!(pipe::partials(dir), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn storage_full_from_the_engine_is_disk_full() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    let ctx = PipelineCtx::without_journal();

    let spawn_full = FakeEngine::ok(fake::wav_probe()).with_normalize(|_, _| {
        Err(EngineError::Spawn(io::Error::from(
            io::ErrorKind::StorageFull,
        )))
    });
    let (o, _) = pipe::run(Arc::new(spawn_full), &ctx, &wav, Settings::default()).await;
    let f = failed(&o);
    assert_eq!(f.kind, FailureKind::DiskFull);
    assert_eq!(f.message, "Not enough disk space");
    assert_eq!(f.action(), Action::Retry);
    assert!(f.detail.contains("no storage space"), "{}", f.detail);
    no_leftovers(dir.path());

    for stderr in [
        "[out#0/wav] Error writing trailer: No space left on device",
        "av_interleaved_write_frame(): There is not enough space on the disk.",
    ] {
        let engine = FakeEngine::ok(fake::wav_probe()).with_normalize(move |_, _| {
            Err(EngineError::Failed {
                code: Some(1),
                stderr_tail: stderr.into(),
            })
        });
        let (o, _) = pipe::run(Arc::new(engine), &ctx, &wav, Settings::default()).await;
        let f = failed(&o);
        assert_eq!(f.kind, FailureKind::DiskFull, "{stderr}");
        assert!(f.detail.contains(stderr), "the raw stderr is the detail");
        no_leftovers(dir.path());
    }
}

#[tokio::test]
async fn the_free_space_estimate_is_checked_before_any_work() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    // Large enough that the size bound (8× the input) does not apply.
    fs::write(&wav, vec![0u8; 2_000_000]).unwrap();
    // 60 s of 16-bit stereo 44.1 kHz WAV is 10.6 MB; with 10 % plus 10 MB,
    // 21.6 MB are needed.
    let need = 44_100u64 * 2 * 2 * 60;
    let need = need + need / 10 + 10_000_000;
    for (free, ok) in [(need - 1, false), (need, true)] {
        let engine = Arc::new(FakeEngine::ok(fake::wav_probe()));
        let ctx = PipelineCtx::without_journal().with_free_space(Arc::new(move |_| Ok(free)));
        let (o, events) = pipe::run(engine.clone(), &ctx, &wav, Settings::default()).await;
        if ok {
            pipe::done_output(&o);
        } else {
            let f = failed(&o);
            assert_eq!(f.kind, FailureKind::DiskFull);
            assert_eq!(engine.measures.load(Ordering::SeqCst), 0, "no work started");
            assert!(!events.contains(&FileEvent::Measuring));
        }
    }
    // A free-space query that fails does not block the job.
    let ctx = PipelineCtx::without_journal()
        .with_free_space(Arc::new(|_| Err(io::Error::other("unsupported"))));
    let (o, _) = pipe::run(
        Arc::new(FakeEngine::ok(fake::wav_probe())),
        &ctx,
        &wav,
        Settings::default(),
    )
    .await;
    pipe::done_output(&o);
}

#[tokio::test]
async fn other_engine_failures_are_processing_failed_with_details() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    let ctx = PipelineCtx::without_journal();
    let cases: Vec<(&str, FakeEngine)> = vec![
        (
            "measure crash",
            FakeEngine::ok(fake::wav_probe()).with_measure(|_, _| {
                Err(EngineError::Failed {
                    code: None,
                    stderr_tail: "Segmentation fault".into(),
                })
            }),
        ),
        (
            "normalize failure",
            FakeEngine::ok(fake::wav_probe()).with_normalize(|_, _| {
                Err(EngineError::Failed {
                    code: Some(234),
                    stderr_tail: "Error while filtering: Cannot allocate memory".into(),
                })
            }),
        ),
        (
            "unparseable measurement",
            FakeEngine::ok(fake::wav_probe()).with_measure(|_, _| {
                Err(EngineError::Parse {
                    what: "loudnorm JSON",
                    stderr_tail: "garbage".into(),
                })
            }),
        ),
        (
            "too short",
            FakeEngine::ok(fake::wav_probe()).with_measure(|_, _| Err(EngineError::TooShort)),
        ),
    ];
    for (what, engine) in cases {
        let (o, _) = pipe::run(Arc::new(engine), &ctx, &wav, Settings::default()).await;
        let f = failed(&o);
        assert_eq!(f.kind, FailureKind::Other, "{what}");
        assert_eq!(f.message, "Processing failed");
        assert_eq!(f.action(), Action::RetryWithDetails);
        assert!(!f.detail.is_empty(), "{what}");
        no_leftovers(dir.path());
    }
}

#[tokio::test]
async fn input_deleted_mid_run_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    let engine = FakeEngine::ok(fake::wav_probe()).with_measure(|path, _| {
        fs::remove_file(path).unwrap();
        Err(EngineError::Failed {
            code: Some(1),
            stderr_tail: "Error opening input: No such file or directory".into(),
        })
    });
    let (o, _) = pipe::run(
        Arc::new(engine),
        &PipelineCtx::without_journal(),
        &wav,
        Settings::default(),
    )
    .await;
    assert_eq!(failed(&o).kind, FailureKind::Missing);
}

#[tokio::test]
async fn version_mismatch_is_escalated() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    let engine = FakeEngine::ok(fake::wav_probe()).with_probe(|_| {
        Err(EngineError::VersionMismatch {
            expected: "9.1",
            found: "6.0".into(),
        })
    });
    let (o, _) = pipe::run(
        Arc::new(engine),
        &PipelineCtx::without_journal(),
        &wav,
        Settings::default(),
    )
    .await;
    assert!(matches!(o, FileOutcome::EngineBroken(_)), "{o:?}");
}

#[tokio::test]
async fn no_audio_stream_is_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.m4a");
    let engine = FakeEngine::ok(loudnorm_core::engine::Probe {
        has_audio: false,
        format_name: "mov,mp4,m4a".into(),
        ..Default::default()
    });
    let (o, _) = pipe::run(
        Arc::new(engine),
        &PipelineCtx::without_journal(),
        &wav,
        Settings::default(),
    )
    .await;
    let f = failed(&o);
    assert_eq!(f.kind, FailureKind::Unreadable);
    assert!(f.detail.contains("no audio stream"));
}

// ---------------------------------------------------------------------------
// D-32 with a fake engine: exact control over what the verify pass sees.

/// Measures the input at −20 / −10 (plan: +6 dB to −14 / −4), then returns
/// `verify` for every measure of an encoded file.
fn lossy_engine(
    verify: impl Fn(usize) -> loudnorm_core::engine::Measurement + Send + Sync + 'static,
) -> FakeEngine {
    // −20 LUFS / −7.5 dBTP: +6 dB to −14 LUFS puts the peak at −1.5 dBTP,
    // within 1 dB of the ceiling, so the output is verified (D-34).
    FakeEngine::ok(fake::mp3_probe()).with_measure(move |_, n| {
        Ok(if n == 0 {
            fake::measurement(-20.0, -7.5)
        } else {
            verify(n)
        })
    })
}

#[tokio::test]
async fn a_good_lossy_encode_is_not_corrected_and_shows_measured_values() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = input(dir.path(), "a.mp3");
    let engine = Arc::new(lossy_engine(|_| fake::measurement(-14.2, -3.7)));
    let (o, events) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &mp3,
        Settings::default(),
    )
    .await;
    let FileOutcome::Done {
        after_lufs,
        after_tp,
        before_lufs,
        ..
    } = o
    else {
        panic!("{o:?}")
    };
    assert_eq!((before_lufs, after_lufs, after_tp), (-20.0, -14.2, -3.7));
    assert_eq!(engine.normalizes.load(Ordering::SeqCst), 1);
    assert_eq!(engine.measures.load(Ordering::SeqCst), 2);
    assert_eq!(
        events
            .iter()
            .filter(|e| **e == FileEvent::Verifying)
            .count(),
        1
    );
}

#[tokio::test]
async fn a_bad_lossy_encode_is_corrected_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = input(dir.path(), "a.mp3");
    // Every encode measures 1 LU too quiet: a correction is due each time,
    // but only one may happen.
    let engine = Arc::new(lossy_engine(|n| {
        if n == 1 {
            fake::measurement(-15.0, -4.5)
        } else {
            fake::measurement(-14.6, -4.0)
        }
    }));
    let (o, events) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &mp3,
        Settings::default(),
    )
    .await;
    let FileOutcome::Done {
        after_lufs,
        after_tp,
        output,
        ..
    } = o
    else {
        panic!("{o:?}")
    };
    assert_eq!(
        engine.normalizes.load(Ordering::SeqCst),
        2,
        "one correction"
    );
    assert_eq!(engine.measures.load(Ordering::SeqCst), 3);
    let gains = engine.gains.lock().unwrap().clone();
    assert!((gains[0] - 6.0).abs() < 1e-9);
    assert!((gains[1] - 7.0).abs() < 1e-9, "gain += plan − measured");
    // The corrected encode is closer, so it is kept, and its measured
    // values are shown.
    assert_eq!((after_lufs, after_tp), (-14.6, -4.0));
    let outputs = engine.outputs.lock().unwrap().clone();
    assert_ne!(
        outputs[0], outputs[1],
        "the correction goes to its own temp"
    );
    assert!(output.is_file());
    no_leftovers(dir.path());
    let kinds: Vec<_> = events
        .iter()
        .filter(|e| !matches!(e, FileEvent::Normalizing(p) if *p > 0.0))
        .collect();
    assert_eq!(
        kinds,
        [
            &FileEvent::Checking,
            &FileEvent::Measuring,
            &FileEvent::Normalizing(0.0),
            &FileEvent::Verifying,
            &FileEvent::Normalizing(0.0),
            &FileEvent::Verifying,
        ]
    );
}

#[tokio::test]
async fn a_correction_that_lands_worse_is_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = input(dir.path(), "a.mp3");
    // The first encode is 0.4 LU quiet (a correction is due); the
    // correction overshoots the ceiling, so the first encode is kept.
    let engine = Arc::new(lossy_engine(|n| {
        if n == 1 {
            fake::measurement(-14.4, -1.6)
        } else {
            fake::measurement(-14.0, -0.7)
        }
    }));
    let (o, _) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &mp3,
        Settings::default(),
    )
    .await;
    let FileOutcome::Done {
        after_lufs,
        after_tp,
        output,
        ..
    } = o
    else {
        panic!("{o:?}")
    };
    assert_eq!(engine.normalizes.load(Ordering::SeqCst), 2);
    assert_eq!((after_lufs, after_tp), (-14.4, -1.6));
    // The correction was capped by the measured peak: −1.1 − (−1.6) = 0.5.
    let gains = engine.gains.lock().unwrap().clone();
    assert!((gains[1] - 6.4).abs() < 1e-9, "{gains:?}");
    assert!(output.is_file());
    no_leftovers(dir.path());
}

#[tokio::test]
async fn an_over_ceiling_encode_is_turned_down_and_reported_as_limited() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = input(dir.path(), "a.mp3");
    let engine = Arc::new(lossy_engine(|n| {
        if n == 1 {
            fake::measurement(-14.0, -0.6)
        } else {
            fake::measurement(-14.5, -1.1)
        }
    }));
    let (o, _) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &mp3,
        Settings::default(),
    )
    .await;
    let FileOutcome::Done {
        after_lufs,
        limited_by_peak,
        ..
    } = o
    else {
        panic!("{o:?}")
    };
    let gains = engine.gains.lock().unwrap().clone();
    assert!((gains[1] - 5.5).abs() < 1e-9, "{gains:?}");
    assert_eq!(after_lufs, -14.5);
    assert!(limited_by_peak);
}

#[tokio::test]
async fn verify_can_be_turned_off_for_benchmarks() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = input(dir.path(), "a.mp3");
    let engine = Arc::new(lossy_engine(|_| fake::measurement(-30.0, -20.0)));
    let ctx = PipelineCtx::without_journal().with_lossy_verify(false);
    let (o, events) = pipe::run(engine.clone(), &ctx, &mp3, Settings::default()).await;
    let FileOutcome::Done { after_lufs, .. } = o else {
        panic!("{o:?}")
    };
    assert_eq!(after_lufs, -14.0, "computed, not measured");
    assert_eq!(engine.measures.load(Ordering::SeqCst), 1);
    assert!(!events.contains(&FileEvent::Verifying));
}

// ---------------------------------------------------------------------------
// Cleanup and the journal.

#[tokio::test]
async fn temp_files_are_journaled_and_cleaned_on_every_path() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let journal_path = data.path().join("journal.json");
    let journal = Journal::open(common::test_lock(), &journal_path);
    let ctx = PipelineCtx::new(journal.clone());
    let wav = input(dir.path(), "a.wav");

    // While normalize runs the temp file is in the journal.
    let j = journal.clone();
    let engine = FakeEngine::ok(fake::wav_probe()).with_normalize(move |job, _| {
        assert_eq!(j.temp_files(), std::slice::from_ref(&job.output));
        assert!(job.output.is_file());
        let name = job
            .output
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with(".a_normalized.loudnorm-"), "{name}");
        assert!(name.ends_with(".partial.wav"), "{name}");
        Ok(())
    });
    let (o, _) = pipe::run(Arc::new(engine), &ctx, &wav, Settings::default()).await;
    pipe::done_output(&o);
    assert!(journal.temp_files().is_empty());
    assert!(!journal_path.exists(), "an empty journal is removed");

    // Failure.
    let engine = FakeEngine::ok(fake::wav_probe()).with_normalize(|_, _| {
        Err(EngineError::Failed {
            code: Some(1),
            stderr_tail: "x".into(),
        })
    });
    let (o, _) = pipe::run(Arc::new(engine), &ctx, &wav, Settings::default()).await;
    failed(&o);
    no_leftovers(dir.path());
    assert!(journal.temp_files().is_empty());

    // Cancel.
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    let engine = FakeEngine::ok(fake::wav_probe()).with_normalize(move |_, _| {
        c.cancel();
        Err(EngineError::Cancelled)
    });
    let o = pipeline::run(
        pipe::job(&wav, Settings::default()),
        Arc::new(engine),
        &ctx,
        cancel,
        |_| {},
    )
    .await;
    assert_eq!(o, FileOutcome::Cancelled);
    no_leftovers(dir.path());
    assert!(journal.temp_files().is_empty());

    // Panic inside the engine call: unwinding drops the temp guard.
    let engine: Arc<dyn loudnorm_core::engine::Engine> =
        Arc::new(FakeEngine::ok(fake::wav_probe()).with_normalize(|_, _| panic!("engine bug")));
    let ctx = Arc::new(ctx);
    let (c2, w2) = (ctx.clone(), wav.clone());
    let joined = tokio::spawn(async move {
        pipeline::run(
            pipe::job(&w2, Settings::default()),
            engine,
            &c2,
            CancellationToken::new(),
            |_| {},
        )
        .await
    })
    .await;
    assert!(joined.unwrap_err().is_panic());
    no_leftovers(dir.path());
    assert!(journal.temp_files().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_future_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    let journal = Journal::open(common::test_lock(), data.path().join("journal.json"));
    let ctx = Arc::new(PipelineCtx::new(journal.clone()));
    let engine = Arc::new(FakeEngine::ok(fake::wav_probe()).hanging());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (c, w) = (ctx.clone(), wav.clone());
    let task = tokio::spawn(async move {
        pipeline::run(
            pipe::job(&w, Settings::default()),
            engine,
            &c,
            CancellationToken::new(),
            move |e| {
                let _ = tx.send(e);
            },
        )
        .await
    });
    // Wait until normalize is running (and its temp file exists).
    while let Some(e) = rx.recv().await {
        if e == FileEvent::Normalizing(1.0) {
            break;
        }
    }
    assert_eq!(pipe::partials(dir.path()).len(), 1);
    assert_eq!(journal.temp_files().len(), 1);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    no_leftovers(dir.path());
    assert!(journal.temp_files().is_empty());
}

// ---------------------------------------------------------------------------
// Review round: inputs are never harmed, no work before a skip, late cancel.

fn with(f: impl FnOnce(&mut Settings)) -> Settings {
    let mut s = Settings::default();
    f(&mut s);
    s
}

#[tokio::test]
async fn overwrite_original_refuses_an_input_that_changed_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    let w = wav.clone();
    // The user saves a newer version while the file is being normalized.
    let engine = FakeEngine::ok(fake::wav_probe()).with_normalize(move |_, _| {
        fs::write(&w, b"the user's newer version, longer than before").unwrap();
        Ok(())
    });
    let settings = with(|s| s.naming = loudnorm_core::settings::Naming::OverwriteOriginal);
    let (o, _) = pipe::run(
        Arc::new(engine),
        &PipelineCtx::without_journal(),
        &wav,
        settings,
    )
    .await;
    let f = failed(&o);
    assert_eq!(f.kind, FailureKind::Other);
    assert!(
        f.detail
            .contains("the file changed while it was being processed"),
        "{}",
        f.detail
    );
    assert_eq!(
        fs::read(&wav).unwrap(),
        b"the user's newer version, longer than before"
    );
    no_leftovers(dir.path());
}

#[tokio::test]
async fn decode_errors_block_overwrite_original_and_warn_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    let before = fs::read(&wav).unwrap();
    let damaged = || {
        FakeEngine::ok(fake::wav_probe()).with_measure(|_, _| {
            Ok(loudnorm_core::engine::Measurement {
                decode_errors: 2,
                ..fake::measurement(-20.0, -10.0)
            })
        })
    };
    let ow = with(|s| s.naming = loudnorm_core::settings::Naming::OverwriteOriginal);
    let ctx = PipelineCtx::without_journal();
    let (o, _) = pipe::run(Arc::new(damaged()), &ctx, &wav, ow).await;
    let f = failed(&o);
    assert_eq!(f.kind, FailureKind::Unreadable);
    assert!(f.detail.contains("left unchanged"), "{}", f.detail);
    assert_eq!(
        fs::read(&wav).unwrap(),
        before,
        "the only copy is untouched"
    );
    no_leftovers(dir.path());

    let (o, _) = pipe::run(Arc::new(damaged()), &ctx, &wav, Settings::default()).await;
    let FileOutcome::Done { warnings, .. } = o else {
        panic!("{o:?}")
    };
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("2 damaged"), "{warnings:?}");
}

#[tokio::test]
async fn a_skip_does_no_expensive_work() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    fs::write(dir.path().join("a_normalized.wav"), b"existing").unwrap();
    let engine = Arc::new(FakeEngine::ok(fake::wav_probe()));
    let settings = with(|s| s.on_conflict = loudnorm_core::settings::Conflict::Skip);
    let (o, events) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &wav,
        settings,
    )
    .await;
    assert!(matches!(o, FileOutcome::Skipped { .. }), "{o:?}");
    assert_eq!(engine.measures.load(Ordering::SeqCst), 0);
    assert_eq!(engine.normalizes.load(Ordering::SeqCst), 0);
    assert_eq!(events, [FileEvent::Checking]);
}

#[tokio::test]
async fn a_folder_at_the_output_name_is_found_before_processing() {
    let dir = tempfile::tempdir().unwrap();
    let wav = input(dir.path(), "a.wav");
    fs::create_dir(dir.path().join("a_normalized.wav")).unwrap();
    let engine = Arc::new(FakeEngine::ok(fake::wav_probe()));
    let settings = with(|s| s.on_conflict = loudnorm_core::settings::Conflict::Overwrite);
    let (o, _) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &wav,
        settings,
    )
    .await;
    let f = failed(&o);
    assert_eq!(f.kind, FailureKind::OutputNotWritable);
    assert!(f.detail.contains("folder"), "{}", f.detail);
    assert_eq!(engine.measures.load(Ordering::SeqCst), 0);
    assert!(dir.path().join("a_normalized.wav").is_dir());
}

#[tokio::test]
async fn cancel_between_verify_and_finalize_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = input(dir.path(), "a.mp3");
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    // The verify pass is the last engine call; cancel arrives as it ends.
    let engine = lossy_engine(move |_| {
        c.cancel();
        fake::measurement(-14.0, -1.6)
    });
    let o = pipeline::run(
        pipe::job(&mp3, Settings::default()),
        Arc::new(engine),
        &PipelineCtx::without_journal(),
        cancel,
        |_| {},
    )
    .await;
    assert_eq!(o, FileOutcome::Cancelled);
    no_leftovers(dir.path());
    assert!(!dir.path().join("a_normalized.mp3").exists());
}

#[tokio::test]
async fn outputs_never_overwrite_inputs_or_earlier_outputs_of_the_batch() {
    use loudnorm_core::settings::{Conflict, OutputFormat};
    let dir = tempfile::tempdir().unwrap();
    let a = input(dir.path(), "a.wav");
    let a_norm = input(dir.path(), "a_normalized.wav");
    let ctx = PipelineCtx::without_journal();
    // Dropped together: `a_normalized.wav` is an input, so `a.wav`'s output
    // goes to `(2)` even under "overwrite".
    ctx.protect_inputs([&a, &a_norm]);
    let overwrite = with(|s| s.on_conflict = Conflict::Overwrite);
    let engine = || Arc::new(FakeEngine::ok(fake::wav_probe()));
    let (o, _) = pipe::run(engine(), &ctx, &a, overwrite.clone()).await;
    assert_eq!(
        pipe::done_output(&o),
        dir.path().join("a_normalized (2).wav")
    );
    assert_eq!(
        fs::read(&a_norm).unwrap(),
        b"not really audio, the fake engine does not care"
    );

    // Two inputs that map to one output name, one after the other in the
    // same batch: the second gets `(2)` instead of overwriting the first.
    let a_mp3 = input(dir.path(), "a.mp3");
    let lossless = with(|s| {
        s.on_conflict = Conflict::Overwrite;
        s.output_format = OutputFormat::Lossless;
    });
    let (o1, _) = pipe::run(engine(), &ctx, &a, lossless.clone()).await;
    let (o2, _) = pipe::run(engine(), &ctx, &a_mp3, lossless.clone()).await;
    assert_eq!(pipe::done_output(&o1), dir.path().join("a_normalized.flac"));
    assert_eq!(
        pipe::done_output(&o2),
        dir.path().join("a_normalized (2).flac")
    );

    // A new batch may overwrite it again.
    ctx.release_batch();
    let (o3, _) = pipe::run(engine(), &ctx, &a_mp3, lossless).await;
    assert_eq!(pipe::done_output(&o3), dir.path().join("a_normalized.flac"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_input_is_never_overwritten_through_the_output_name() {
    let dir = tempfile::tempdir().unwrap();
    let real = input(dir.path(), "x_normalized.wav");
    let link = dir.path().join("x.wav");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let settings = with(|s| s.on_conflict = loudnorm_core::settings::Conflict::Overwrite);
    let (o, _) = pipe::run(
        Arc::new(FakeEngine::ok(fake::wav_probe())),
        &PipelineCtx::without_journal(),
        &link,
        settings,
    )
    .await;
    assert_eq!(
        pipe::done_output(&o),
        dir.path().join("x_normalized (2).wav")
    );
    assert_eq!(
        fs::read(&real).unwrap(),
        b"not really audio, the fake engine does not care"
    );
}

#[tokio::test]
async fn an_unrisky_lossy_output_is_an_unverified_estimate() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = input(dir.path(), "a.mp3");
    // −20 / −12: +6 dB puts the peak at −6 dBTP, far from the ceiling.
    let engine = Arc::new(
        FakeEngine::ok(fake::mp3_probe()).with_measure(|_, _| Ok(fake::measurement(-20.0, -12.0))),
    );
    let (o, events) = pipe::run(
        engine.clone(),
        &PipelineCtx::without_journal(),
        &mp3,
        Settings::default(),
    )
    .await;
    let FileOutcome::Done {
        after_lufs,
        after_tp,
        after_is_estimate,
        ..
    } = o
    else {
        panic!("{o:?}")
    };
    assert!(after_is_estimate);
    assert_eq!((after_lufs, after_tp), (-14.0, -6.0), "computed");
    assert_eq!(engine.measures.load(Ordering::SeqCst), 1);
    assert!(!events.contains(&FileEvent::Verifying));
    // Lossless outputs are never estimates.
    let wav = input(dir.path(), "b.wav");
    let (o, _) = pipe::run(
        Arc::new(FakeEngine::ok(fake::wav_probe())),
        &PipelineCtx::without_journal(),
        &wav,
        Settings::default(),
    )
    .await;
    assert!(matches!(
        o,
        FileOutcome::Done {
            after_is_estimate: false,
            ..
        }
    ));
}
