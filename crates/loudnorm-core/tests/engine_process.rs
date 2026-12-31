//! Engine process control: progress, cancellation, and children dying with
//! the app.

mod common;

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{STREAMING, fixtures, ok, procs};
use loudnorm_core::engine::{
    Engine, EngineError, FfmpegEngine, Measurement, NormalizeJob, plan_gain,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Cancel tests need an input that takes much longer to process than the
/// test waits: at least ten minutes.
const LONG_SECS: f64 = 11.0 * 60.0;

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// A normalize job for `input` without running the measure pass (slow on
/// ten-minute inputs). The measurement is made up but plausible; only the
/// planned gain reaches ffmpeg.
async fn job(engine: &FfmpegEngine, input: &Path, output: &Path) -> NormalizeJob {
    let probe = engine.probe(input).await.unwrap();
    let measured = Measurement {
        input_i: -21.0,
        input_tp: -18.0,
        input_lra: 0.0,
        input_thresh: -31.0,
        target_offset: 0.0,
        output_i: None,
        output_tp: None,
        normalization_type: None,
        decode_errors: 0,
        decode_errors_tail_only: false,
        decoded_secs: None,
    };
    NormalizeJob {
        input: input.to_owned(),
        output: output.to_owned(),
        measured,
        gain: plan_gain(&measured, &STREAMING),
        duration: probe.duration,
        // The slowest FLAC setting: a plain gain is otherwise so fast that
        // there would be no time to watch progress or cancel.
        codec_args: os(&["-c:a", "flac", "-compression_level", "12"]),
        container_args: os(&["-f", "flac"]),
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
    let job = job(&engine, &input, &dir.path().join("out.flac")).await;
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
    let mut job = job(&engine, &input, &dir.path().join("out.flac")).await;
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
    let job = job(&engine, &input, &dir.path().join("out.flac")).await;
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
    // The child was killed *and awaited* (reaped), so at this instant it
    // must not exist at all, not even as a zombie.
    assert!(
        !procs::exists(pid),
        "ffmpeg {pid} still exists when Cancelled was returned"
    );
    let gone = procs::wait_gone(pid, Duration::from_secs(1));
    eprintln!("cancel returned after {returned:?}; ffmpeg {pid} gone after {gone:?} more");
    assert!(gone.is_some(), "ffmpeg {pid} still alive 1 s after cancel");
    assert!(returned + gone.unwrap() < Duration::from_secs(1));
}

/// Counts the engine children started (the journal's hook).
#[derive(Default)]
struct Starts(std::sync::atomic::AtomicUsize);

impl loudnorm_core::engine::SpawnObserver for Starts {
    fn started(&self, _: u32, _: &Path, _: loudnorm_core::engine::SpawnKind) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    fn ended(&self, _: u32, _: &Path, _: loudnorm_core::engine::SpawnKind) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_before_start_spawns_nothing() {
    let Some(engine) = common::engine() else {
        return;
    };
    let starts = std::sync::Arc::new(Starts::default());
    let engine = engine.with_spawn_observer(starts.clone());
    let started = || starts.0.load(std::sync::atomic::Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("whatever.wav");

    let cancel = CancellationToken::new();
    cancel.cancel();
    let r = engine.measure(&input, &STREAMING, &cancel).await;
    assert!(matches!(r, Err(EngineError::Cancelled)), "{r:?}");
    let job = NormalizeJob {
        input: input.clone(),
        output: dir.path().join("out.flac"),
        measured: Measurement {
            input_i: -20.0,
            input_tp: -10.0,
            input_lra: 1.0,
            input_thresh: -30.0,
            target_offset: 0.0,
            output_i: None,
            output_tp: None,
            normalization_type: None,
            decode_errors: 0,
            decode_errors_tail_only: false,
            decoded_secs: None,
        },
        gain: plan_gain(
            &Measurement {
                input_i: -20.0,
                input_tp: -10.0,
                input_lra: 1.0,
                input_thresh: -30.0,
                target_offset: 0.0,
                output_i: None,
                output_tp: None,
                normalization_type: None,
                decode_errors: 0,
                decode_errors_tail_only: false,
                decoded_secs: None,
            },
            &STREAMING,
        ),
        duration: None,
        codec_args: Vec::new(),
        container_args: Vec::new(),
    };
    let (tx, _rx) = mpsc::channel(1);
    let r = engine.normalize(&job, &tx, &cancel).await;
    assert!(matches!(r, Err(EngineError::Cancelled)), "{r:?}");
    assert_eq!(started(), 0, "a cancelled call started the engine");

    // Positive control: without cancel the engine does start (and fails on
    // the missing input).
    let r = engine
        .measure(&input, &STREAMING, &CancellationToken::new())
        .await;
    assert!(matches!(r, Err(EngineError::Failed { .. })), "{r:?}");
    assert_eq!(started(), 1, "the counting works");
}

/// Progress must never hold up the engine: a channel with room for one
/// value that nobody reads still lets normalize finish, and cancel still
/// works while it is full.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_unread_progress_channel_never_blocks() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("pink.wav");
    ok(fixtures::pink_noise(
        engine.ffmpeg(),
        &input,
        30.0,
        &["-c:a", "pcm_s16le"],
    ));
    let short_job = job(&engine, &input, &dir.path().join("out.flac")).await;
    let (tx, rx) = mpsc::channel(1);
    let finished = tokio::time::timeout(
        Duration::from_secs(60),
        engine.normalize(&short_job, &tx, &CancellationToken::new()),
    )
    .await
    .expect("normalize hung on a full progress channel");
    finished.unwrap();
    drop(rx);

    // Cancel while the channel is full.
    let long = dir.path().join("long-full-channel-input.flac");
    ok(fixtures::long_tone(engine.ffmpeg(), &long, LONG_SECS));
    let long_job = job(&engine, &long, &dir.path().join("out2.flac")).await;
    let (tx, rx) = mpsc::channel(1);
    let cancel = CancellationToken::new();
    let task = {
        let engine = engine.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { engine.normalize(&long_job, &tx, &cancel).await })
    };
    let marker = long.to_string_lossy().into_owned();
    let (pid, _) = procs::find_by_arg(&marker, Duration::from_secs(10)).expect("ffmpeg process");
    // Let progress fill the one slot.
    tokio::time::sleep(Duration::from_millis(500)).await;
    cancel.cancel();
    let r = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("cancel ignored while the progress channel was full")
        .unwrap();
    assert!(matches!(r, Err(EngineError::Cancelled)), "{r:?}");
    assert!(!procs::exists(pid));
    drop(rx);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_100_when_ffmpeg_fails() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("pink.wav");
    ok(fixtures::pink_noise(
        engine.ffmpeg(),
        &input,
        5.0,
        &["-c:a", "pcm_s16le"],
    ));
    let mut job = job(&engine, &input, &dir.path().join("out.flac")).await;
    // ffmpeg reads the whole input, then fails at the end because the
    // output directory does not exist.
    job.output = dir.path().join("missing-dir").join("out.flac");
    let (tx, mut rx) = mpsc::channel(4096);
    let r = engine.normalize(&job, &tx, &CancellationToken::new()).await;
    assert!(matches!(r, Err(EngineError::Failed { .. })), "{r:?}");
    drop(tx);
    while let Some(p) = rx.recv().await {
        assert!(p < 100.0, "sent {p} for a failed run");
    }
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
    let job = job(&engine, &input, &dir.path().join("out.flac")).await;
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
