//! Engine process control: progress, cancellation, and children dying with
//! the app.

mod common;

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{STREAMING, fixtures, ok, procs};
use loudnorm_core::engine::{Engine, EngineError, FfmpegEngine, Measurement, NormalizeJob};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Cancel tests need an input that takes much longer to process than the
/// test waits: at least ten minutes.
const LONG_SECS: f64 = 11.0 * 60.0;

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// A normalize job for `input` without running the measure pass (which
/// would take as long as the input is). The values are plausible for the
/// long tone; loudnorm only needs them to be in range.
async fn job(engine: &FfmpegEngine, input: &Path, output: &Path) -> NormalizeJob {
    let probe = engine.probe(input).await.unwrap();
    NormalizeJob {
        input: input.to_owned(),
        output: output.to_owned(),
        params: STREAMING,
        measured: Measurement {
            input_i: -21.0,
            input_tp: -18.0,
            input_lra: 0.0,
            input_thresh: -31.0,
            target_offset: 0.0,
            output_i: None,
            output_tp: None,
            normalization_type: None,
        },
        sample_rate: probe.sample_rate,
        duration: probe.duration,
        codec_args: os(&["-c:a", "pcm_s16le"]),
        container_args: os(&["-f", "wav"]),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn progress_is_monotonic_rate_limited_and_ends_at_100() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("pink.wav");
    ok(fixtures::pink_noise(
        engine.ffmpeg(),
        &input,
        90.0,
        &["-c:a", "pcm_s16le"],
    ));
    let job = job(&engine, &input, &dir.path().join("out.wav")).await;
    assert!(job.duration.is_some());

    let (tx, mut rx) = mpsc::channel(4096);
    let collector = tokio::spawn(async move {
        let mut got = Vec::new();
        while let Some(p) = rx.recv().await {
            got.push((Instant::now(), p));
        }
        got
    });
    let start = Instant::now();
    let result = engine.normalize(&job, &tx, &CancellationToken::new()).await;
    let elapsed = start.elapsed();
    drop(tx);
    result.unwrap();
    let got = collector.await.unwrap();
    let values: Vec<f32> = got.iter().map(|(_, p)| *p).collect();
    eprintln!("{} updates in {elapsed:?}: {values:?}", values.len());

    assert!(values.len() >= 3, "too few updates: {values:?}");
    assert!(
        values.windows(2).all(|w| w[0] <= w[1]),
        "not monotonic: {values:?}"
    );
    assert!(values.iter().all(|p| (0.0..=100.0).contains(p)));
    assert_eq!(values.last(), Some(&100.0));
    // At most ~10 per second, plus the final 100 which bypasses the limit.
    let max = (elapsed.as_secs_f64() * 10.0).ceil() as usize + 2;
    assert!(
        values.len() <= max,
        "{} updates in {elapsed:?}",
        values.len()
    );
    // Consecutive intermediate updates are at least ~100 ms apart (allow
    // for scheduling jitter on the receiving side).
    let intermediate = &got[..got.len() - 1];
    for w in intermediate.windows(2) {
        let gap = w[1].0 - w[0].0;
        assert!(gap >= Duration::from_millis(60), "updates {gap:?} apart");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_progress_when_duration_is_unknown() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("pink.wav");
    ok(fixtures::pink_noise(
        engine.ffmpeg(),
        &input,
        3.0,
        &["-c:a", "pcm_s16le"],
    ));
    let mut job = job(&engine, &input, &dir.path().join("out.wav")).await;
    job.duration = None;
    let (tx, mut rx) = mpsc::channel(64);
    engine
        .normalize(&job, &tx, &CancellationToken::new())
        .await
        .unwrap();
    drop(tx);
    assert_eq!(rx.recv().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_kills_ffmpeg_within_a_second() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("long-cancel-input.flac");
    ok(fixtures::long_tone(engine.ffmpeg(), &input, LONG_SECS));
    let job = job(&engine, &input, &dir.path().join("out.wav")).await;
    assert!(job.duration.unwrap() >= 600.0);

    let (tx, mut rx) = mpsc::channel(4096);
    let cancel = CancellationToken::new();
    let task = {
        let engine = engine.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { engine.normalize(&job, &tx, &cancel).await })
    };

    // Wait until ffmpeg is really working.
    let first = tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await
        .expect("no progress within 30 s")
        .expect("progress channel closed");
    assert!(first < 50.0, "the input is too short to cancel: {first}%");
    let marker = input.to_string_lossy().into_owned();
    let (pid, _) = procs::find_by_arg(&marker, Duration::from_secs(5)).expect("ffmpeg process");

    let start = Instant::now();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("normalize did not return within 1 s of cancel")
        .unwrap();
    let returned = start.elapsed();
    assert!(matches!(result, Err(EngineError::Cancelled)), "{result:?}");
    // The child was awaited, so it must already be gone.
    let gone = procs::wait_gone(pid, Duration::from_secs(1));
    eprintln!("cancel returned after {returned:?}; ffmpeg {pid} gone after {gone:?} more");
    assert!(gone.is_some(), "ffmpeg {pid} still alive 1 s after cancel");
    assert!(returned + gone.unwrap() < Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_before_start_spawns_nothing() {
    let Some(engine) = common::engine() else {
        return;
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    let r = engine
        .measure(Path::new("whatever.wav"), &STREAMING, &cancel)
        .await;
    assert!(matches!(r, Err(EngineError::Cancelled)));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_interrupts_a_measure() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("long-measure-input.flac");
    ok(fixtures::long_tone(engine.ffmpeg(), &input, LONG_SECS));
    let cancel = CancellationToken::new();
    let task = {
        let engine = engine.clone();
        let cancel = cancel.clone();
        let input = input.clone();
        tokio::spawn(async move { engine.measure(&input, &STREAMING, &cancel).await })
    };
    let marker = input.to_string_lossy().into_owned();
    let (pid, _) = procs::find_by_arg(&marker, Duration::from_secs(10)).expect("ffmpeg process");
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("measure did not return within 1 s of cancel")
        .unwrap();
    assert!(matches!(result, Err(EngineError::Cancelled)), "{result:?}");
    assert!(procs::wait_gone(pid, Duration::from_secs(1)).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_future_kills_ffmpeg() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("long-drop-input.flac");
    ok(fixtures::long_tone(engine.ffmpeg(), &input, LONG_SECS));
    let job = job(&engine, &input, &dir.path().join("out.wav")).await;
    let (tx, mut rx) = mpsc::channel(4096);
    let cancel = CancellationToken::new();
    let task = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.normalize(&job, &tx, &cancel).await })
    };
    tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await
        .expect("no progress within 30 s");
    let marker = input.to_string_lossy().into_owned();
    let (pid, _) = procs::find_by_arg(&marker, Duration::from_secs(5)).expect("ffmpeg process");
    // Aborting the task drops the future and the Child (`kill_on_drop`).
    task.abort();
    let _ = task.await;
    assert!(
        procs::wait_gone(pid, Duration::from_secs(1)).is_some(),
        "ffmpeg {pid} survived its dropped future"
    );
}

// ---------------------------------------------------------------------------
// Kill on app death. The test re-runs this test binary as a stand-in "app"
// (`fake_app`), which starts the engine; the test then hard-kills the app
// and checks the app's ffmpeg dies with it.

/// Set to the input path when this binary runs as the fake app.
const FAKE_APP_ENV: &str = "LOUDNORM_TEST_FAKE_APP_INPUT";

/// Not a real test: the entry point of the fake app. Without
/// `LOUDNORM_TEST_FAKE_APP_INPUT` it does nothing.
#[test]
fn fake_app() {
    let Some(input) = std::env::var_os(FAKE_APP_ENV) else {
        return;
    };
    let engine = common::engine().expect("engine");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let cancel = CancellationToken::new();
        let measure = engine.measure(Path::new(&input), &STREAMING, &cancel);
        // Runs until the parent test kills this process.
        let _ = tokio::time::timeout(Duration::from_secs(120), measure).await;
    });
    panic!("the fake app should have been killed");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn engine_dies_when_the_app_is_killed() {
    use std::process::{Command, Stdio};

    let Some((ffmpeg, _)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("long-app-death-input.flac");
    ok(fixtures::long_tone(&ffmpeg, &input, LONG_SECS));

    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["fake_app", "--exact", "--nocapture", "--test-threads=1"])
        .env(FAKE_APP_ENV, &input)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let marker = input.to_string_lossy().into_owned();
    let found = procs::find_by_arg(&marker, Duration::from_secs(20));
    let Some((pid, parent)) = found else {
        let _ = app.kill();
        panic!("the fake app did not start ffmpeg");
    };
    assert_eq!(parent, Some(app.id()), "ffmpeg is the fake app's child");
    assert!(procs::alive(pid));

    // SIGKILL on Linux, TerminateProcess on Windows: no cleanup code runs.
    app.kill().unwrap();
    app.wait().unwrap();
    let gone = procs::wait_gone(pid, Duration::from_secs(1));
    eprintln!("ffmpeg {pid} gone {gone:?} after the app was killed");
    if gone.is_none() {
        procs::kill(pid);
        panic!("ffmpeg {pid} outlived the killed app");
    }
}
