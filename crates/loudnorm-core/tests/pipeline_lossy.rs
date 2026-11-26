//! D-32: lossy outputs are verified and corrected at most once. Uses the P2
//! reviewer's worst cases (speech to MP3 128k/320k, AAC 256k, Opus 128k;
//! pink noise to WMA 128k) against the real engine.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::{STREAMING, fixtures, ok, pipe};
use loudnorm_core::engine::{Engine, FfmpegEngine, SpawnKind, SpawnObserver, plan_gain};
use loudnorm_core::pipeline::{FileEvent, FileOutcome, PipelineCtx};
use loudnorm_core::settings::Settings;
use tokio_util::sync::CancellationToken;

/// Counts engine children by kind.
#[derive(Default)]
struct Counter {
    normalizes: AtomicUsize,
    measures: AtomicUsize,
    live: Mutex<Vec<u32>>,
}

impl SpawnObserver for Counter {
    fn started(&self, pid: u32, _exe: &Path, kind: SpawnKind) {
        match kind {
            SpawnKind::Normalize => self.normalizes.fetch_add(1, Ordering::SeqCst),
            SpawnKind::Measure => self.measures.fetch_add(1, Ordering::SeqCst),
            _ => 0,
        };
        self.live.lock().unwrap().push(pid);
    }

    fn ended(&self, pid: u32, _exe: &Path, _kind: SpawnKind) {
        self.live.lock().unwrap().retain(|p| *p != pid);
    }
}

fn encode(ffmpeg: &Path, input: &Path, out: &Path, args: &[&str]) {
    let st = Command::new(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"])
        .arg(input)
        .args(args)
        .arg(out)
        .status()
        .unwrap();
    assert!(st.success(), "encoding {}", out.display());
}

#[tokio::test(flavor = "multi_thread")]
async fn worst_lossy_cases_end_within_tolerance_with_at_most_one_correction() {
    let Some(base) = common::engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let speech = dir.path().join("speech.wav");
    ok(fixtures::speech_like(base.ffmpeg(), &speech, 30.0));
    let pink = dir.path().join("pink.wav");
    ok(fixtures::pink_noise(
        base.ffmpeg(),
        &pink,
        30.0,
        &["-c:a", "pcm_s16le"],
    ));

    let cases: [(&str, &PathBuf, &[&str]); 5] = [
        (
            "speech-128.mp3",
            &speech,
            &["-c:a", "libmp3lame", "-b:a", "128k"],
        ),
        (
            "speech-320.mp3",
            &speech,
            &["-c:a", "libmp3lame", "-b:a", "320k"],
        ),
        ("speech-256.m4a", &speech, &["-c:a", "aac", "-b:a", "256k"]),
        (
            "speech-128.opus",
            &speech,
            &["-c:a", "libopus", "-b:a", "128k"],
        ),
        ("pink-128.wma", &pink, &["-c:a", "wmav2", "-b:a", "128k"]),
    ];
    let mut problems = Vec::new();
    for (name, src, args) in cases {
        let input = dir.path().join(name);
        encode(base.ffmpeg(), src, &input, args);

        // The plan the pipeline will compute, from the input's measurement.
        let measured = base
            .measure(&input, &STREAMING, &CancellationToken::new())
            .await
            .unwrap();
        let plan = plan_gain(&measured, &STREAMING);

        let counter = Arc::new(Counter::default());
        let engine = Arc::new(
            FfmpegEngine::new(base.ffmpeg(), base.ffprobe()).with_spawn_observer(counter.clone()),
        );
        let (outcome, events) = pipe::run(
            engine.clone(),
            &PipelineCtx::without_journal(),
            &input,
            Settings::default(),
        )
        .await;
        let FileOutcome::Done {
            after_lufs,
            after_tp,
            after_is_estimate,
            output,
            ..
        } = outcome
        else {
            panic!("{name}: {outcome:?}")
        };
        let risky = loudnorm_core::pipeline::is_risky(&plan, &STREAMING);
        assert_eq!(after_is_estimate, !risky, "{name}: D-34");
        let normalizes = counter.normalizes.load(Ordering::SeqCst);
        let corrections = normalizes - 1;
        let verifies = events
            .iter()
            .filter(|e| **e == FileEvent::Verifying)
            .count();
        assert!(normalizes <= 2, "{name}: at most one correction");
        if risky {
            assert_eq!(verifies, normalizes, "{name}: each encode is verified");
        } else {
            assert_eq!((verifies, normalizes), (0, 1), "{name}: not verified");
        }
        assert!(
            counter.live.lock().unwrap().is_empty(),
            "{name}: every child ended"
        );

        let m = pipe::remeasure(&base, &output).await;
        eprintln!(
            "{name}: plan {:.2}/{:.2}, shown {after_lufs:.2}/{after_tp:.2}, \
             re-measured {:.2}/{:.2}, corrections {corrections}",
            plan.expected_i, plan.expected_tp, m.input_i, m.input_tp
        );
        if risky {
            // The shown values are the measured ones.
            assert!((m.input_i - after_lufs).abs() < 0.02, "{name}");
            assert!((m.input_tp - after_tp).abs() < 0.02, "{name}");
        }
        if (m.input_i - plan.expected_i).abs() > 0.5 {
            problems.push(format!(
                "{name}: {:.2} vs plan {:.2}",
                m.input_i, plan.expected_i
            ));
        }
        if m.input_tp > STREAMING.tp + 0.1 {
            problems.push(format!("{name}: true peak {:.2}", m.input_tp));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn lossless_outputs_are_not_re_measured() {
    let Some(base) = common::engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("a.flac");
    ok(fixtures::pink_noise(
        base.ffmpeg(),
        &input,
        5.0,
        &["-c:a", "flac"],
    ));
    let counter = Arc::new(Counter::default());
    let engine = Arc::new(
        FfmpegEngine::new(base.ffmpeg(), base.ffprobe()).with_spawn_observer(counter.clone()),
    );
    let (o, events) = pipe::run(
        engine,
        &PipelineCtx::without_journal(),
        &input,
        Settings::default(),
    )
    .await;
    pipe::done_output(&o);
    assert_eq!(counter.measures.load(Ordering::SeqCst), 1);
    assert_eq!(counter.normalizes.load(Ordering::SeqCst), 1);
    assert!(!events.contains(&FileEvent::Verifying));
}
