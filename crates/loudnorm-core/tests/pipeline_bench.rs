//! D-32 speed benchmark: what lossy verify-and-correct costs.
//!
//! Ignored by default (it takes several minutes). Run it with
//!
//! ```text
//! cargo nextest run -p loudnorm-core --test pipeline_bench --run-ignored only --no-capture
//! ```
//!
//! It times a one-hour speech-like 128 kbit/s MP3 and a one-hour 256 kbit/s
//! AAC through the full pipeline with verify-and-correct on and off,
//! `LOUDNORM_BENCH_REPS` times each (default 3, alternating on/off), one file
//! at a time and then both at once (the default worker count is two or more
//! on any machine with four or more cores, decision 4). It prints the median
//! wall times and the overhead.

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{fixtures, ok, pipe};
use loudnorm_core::engine::{Engine, FfmpegEngine};
use loudnorm_core::pipeline::{FileOutcome, PipelineCtx};
use loudnorm_core::settings::Settings;

const SECS: f64 = 3600.0;

fn encode(ffmpeg: &Path, input: &Path, out: &Path, args: &[&str]) {
    let st = Command::new(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"])
        .arg(input)
        .args(args)
        .arg(out)
        .status()
        .unwrap();
    assert!(st.success());
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

async fn time_one(
    engine: Arc<dyn Engine>,
    input: &Path,
    verify: bool,
    out_dir: &Path,
) -> (Duration, FileOutcome) {
    let settings = Settings {
        save_location: loudnorm_core::settings::SaveLocation::Folder(out_dir.to_owned()),
        on_conflict: loudnorm_core::settings::Conflict::Overwrite,
        ..Settings::default()
    };
    let ctx = PipelineCtx::without_journal().with_lossy_verify(verify);
    let start = Instant::now();
    let (o, _) = pipe::run(engine, &ctx, input, settings).await;
    (start.elapsed(), o)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "benchmark: several minutes; run with --run-ignored only"]
async fn bench_lossy_verify_overhead() {
    let Some(engine) = common::engine() else {
        return;
    };
    let reps: usize = std::env::var("LOUDNORM_BENCH_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let out_dir = dir.path().join("out");
    std::fs::create_dir(&out_dir).unwrap();
    let wav = dir.path().join("speech.wav");
    ok(fixtures::speech_like(engine.ffmpeg(), &wav, SECS));
    let mp3 = dir.path().join("speech-1h-128k.mp3");
    let aac = dir.path().join("speech-1h-256k.m4a");
    encode(
        engine.ffmpeg(),
        &wav,
        &mp3,
        &["-c:a", "libmp3lame", "-b:a", "128k"],
    );
    encode(
        engine.ffmpeg(),
        &wav,
        &aac,
        &["-c:a", "aac", "-b:a", "256k"],
    );
    std::fs::remove_file(&wav).unwrap();
    let engine: Arc<dyn Engine> = Arc::new(FfmpegEngine::new(engine.ffmpeg(), engine.ffprobe()));

    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let workers = (cores / 2).clamp(1, 4);
    eprintln!("cores {cores}, default workers {workers}, {reps} reps");

    let mut rows = Vec::new();
    for input in [&mp3, &aac] {
        let (mut on, mut off) = (Vec::new(), Vec::new());
        for rep in 0..reps {
            // Alternate the order so caching and thermal drift even out.
            let order = if rep % 2 == 0 {
                [true, false]
            } else {
                [false, true]
            };
            for verify in order {
                let (t, o) = time_one(engine.clone(), input, verify, &out_dir).await;
                let FileOutcome::Done {
                    after_lufs,
                    after_tp,
                    ..
                } = o
                else {
                    panic!("{o:?}")
                };
                eprintln!(
                    "{} verify={verify}: {:.1} s (after {after_lufs:.2} LUFS / {after_tp:.2} dBTP)",
                    name(input),
                    t.as_secs_f64()
                );
                if verify { on.push(t) } else { off.push(t) }
            }
        }
        rows.push((name(input), median(on), median(off)));
    }

    // Both files at once, as two workers would run them.
    let mut both = Vec::new();
    for verify in [true, false] {
        let start = Instant::now();
        let (a, b) = tokio::join!(
            time_one(engine.clone(), &mp3, verify, &out_dir),
            time_one(engine.clone(), &aac, verify, &out_dir),
        );
        assert!(matches!(a.1, FileOutcome::Done { .. }) && matches!(b.1, FileOutcome::Done { .. }));
        both.push(start.elapsed());
    }
    rows.push(("both at once (2 workers)".into(), both[0], both[1]));

    eprintln!("\n| File | With verify | Without | Overhead |\n|---|---|---|---|");
    for (n, on, off) in &rows {
        let pct = (on.as_secs_f64() / off.as_secs_f64() - 1.0) * 100.0;
        eprintln!(
            "| {n} | {:.1} s | {:.1} s | {pct:+.0} % |",
            on.as_secs_f64(),
            off.as_secs_f64()
        );
    }
}

fn name(p: &Path) -> String {
    p.file_name().unwrap().to_string_lossy().into_owned()
}
