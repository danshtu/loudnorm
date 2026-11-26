//! Force-quit mid-normalize, then the launch sweep (D-07, acceptance check
//! "force-quitting mid-batch leaves no partial files and the next launch is
//! clean"). The test re-runs this test binary as a stand-in "app"
//! (`fake_app`) that normalizes a long file with the journal on, hard-kills
//! it, and runs `journal::sweep`.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{fixtures, ok, pipe, procs};
use loudnorm_core::engine::FfmpegEngine;
use loudnorm_core::journal::{self, Journal};
use loudnorm_core::pipeline::{self, PipelineCtx};
use loudnorm_core::settings::Settings;
use tokio_util::sync::CancellationToken;

const INPUT_ENV: &str = "LOUDNORM_TEST_JOURNAL_APP_INPUT";
const JOURNAL_ENV: &str = "LOUDNORM_TEST_JOURNAL_APP_JOURNAL";

/// Not a real test: the fake app's entry point. Does nothing unless the
/// environment variables are set.
#[test]
fn fake_app() {
    let (Some(input), Some(journal_path)) =
        (std::env::var_os(INPUT_ENV), std::env::var_os(JOURNAL_ENV))
    else {
        return;
    };
    let (ffmpeg, ffprobe) = common::engine_paths().expect("engine");
    let journal = Journal::open(PathBuf::from(journal_path));
    let engine = Arc::new(FfmpegEngine::new(ffmpeg, ffprobe).with_spawn_observer(journal.clone()));
    let ctx = PipelineCtx::new(journal);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let job = pipe::job(Path::new(&input), Settings::default());
        let run = pipeline::run(job, engine, &ctx, CancellationToken::new(), |_| {});
        // Runs until the parent test kills this process.
        let _ = tokio::time::timeout(Duration::from_secs(300), run).await;
    });
    panic!("the fake app should have been killed");
}

#[test]
fn sweep_after_a_force_quit_leaves_nothing_behind() {
    let Some((ffmpeg, _)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let journal_path = data.path().join(journal::FILE_NAME);
    let input = dir.path().join("long input.flac");
    ok(fixtures::long_tone(&ffmpeg, &input, 11.0 * 60.0));
    // Unrelated files, including one shaped like a temp file, are never
    // touched: only journal entries are.
    let unrelated = dir.path().join(".other.loudnorm-99.partial.flac");
    let keep = dir.path().join("keep.txt");
    std::fs::write(&unrelated, b"not ours").unwrap();
    std::fs::write(&keep, b"keep").unwrap();

    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["fake_app", "--exact", "--nocapture", "--test-threads=1"])
        .env(INPUT_ENV, &input)
        .env(JOURNAL_ENV, &journal_path)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();

    // Wait until the app is normalizing: a temp file and an ffmpeg PID are
    // in the journal.
    let deadline = Instant::now() + Duration::from_secs(120);
    let (temp, pid) = loop {
        let j = Journal::open(&journal_path);
        if let (Some(t), Some(&p)) = (j.temp_files().first(), j.pids().first())
            && t.is_file()
        {
            break (t.clone(), p);
        }
        if Instant::now() > deadline {
            let _ = app.kill();
            panic!("the fake app never started normalizing");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(procs::alive(pid), "ffmpeg {pid} is running");
    assert!(
        temp.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".long input_normalized.loudnorm-"),
        "{}",
        temp.display()
    );

    // SIGKILL on Unix, TerminateProcess on Windows: no cleanup code runs.
    app.kill().unwrap();
    app.wait().unwrap();
    assert!(temp.exists(), "the force-quit left its temp file");

    let report = journal::sweep(&journal_path, &ffmpeg);
    eprintln!("sweep: {report:?}");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.deleted, std::slice::from_ref(&temp));
    if cfg!(target_os = "macos") {
        // No kill-on-parent-death on macOS: the sweep itself kills the orphan.
        assert_eq!(report.killed, [pid]);
    }
    let gone = procs::wait_gone(pid, Duration::from_secs(5));
    if gone.is_none() {
        procs::kill(pid);
        panic!("ffmpeg {pid} outlived the sweep");
    }
    assert!(!temp.exists());
    assert!(!journal_path.exists(), "the journal is cleared");
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"not ours");
    assert_eq!(std::fs::read(&keep).unwrap(), b"keep");
    let leftovers: Vec<_> = pipe::partials(dir.path())
        .into_iter()
        .filter(|p| *p != unrelated)
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    assert!(input.is_file(), "the input is untouched");

    // The next launch is clean.
    assert_eq!(
        journal::sweep(&journal_path, &ffmpeg),
        journal::SweepReport::default()
    );
}

/// The sweep's kill path on every OS: an ffmpeg started without any
/// kill-on-parent-death (like a macOS orphan) is killed because it is the
/// bundled ffmpeg; a listed PID that runs something else is left alone.
#[test]
fn sweep_kills_listed_bundled_ffmpeg_only() {
    let Some((ffmpeg, _)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let journal_path = dir.path().join(journal::FILE_NAME);
    let out = dir.path().join(".x.loudnorm-1.partial.wav");
    // A plain child: no PDEATHSIG, no Job Object. Runs for minutes.
    let mut orphan = Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg("sine=frequency=1000:sample_rate=8000:duration=600")
        .args(["-f", "wav", "-y"])
        .arg(&out)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let pid = orphan.id();
    let j = Journal::open(&journal_path);
    j.add_process(pid, &ffmpeg);
    j.add_temp(&out);
    // This test process is alive too, but is not ffmpeg.
    j.add_process(std::process::id(), &ffmpeg);
    drop(j);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !out.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }

    let report = journal::sweep(&journal_path, &ffmpeg);
    eprintln!("sweep: {report:?}");
    let status = orphan.wait().unwrap();
    assert!(!status.success(), "ffmpeg was killed: {status:?}");
    assert_eq!(report.killed, [pid]);
    assert_eq!(report.ignored_pids, [std::process::id()]);
    assert!(!out.exists());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}
