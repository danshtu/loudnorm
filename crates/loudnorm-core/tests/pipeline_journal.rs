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
use loudnorm_core::engine::{EngineError, FfmpegEngine};
use loudnorm_core::journal::{self, Journal};
use loudnorm_core::pipeline::{self, PipelineCtx};
use loudnorm_core::settings::Settings;
use tokio_util::sync::CancellationToken;

const INPUT_ENV: &str = "LOUDNORM_TEST_JOURNAL_APP_INPUT";
const JOURNAL_ENV: &str = "LOUDNORM_TEST_JOURNAL_APP_JOURNAL";
const CORRECT_ENV: &str = "LOUDNORM_TEST_JOURNAL_APP_CORRECT";

/// The real engine, except that the measurements are steered so the
/// pipeline always verifies and then corrects (D-32): a real second encode
/// runs while the first temp file still exists.
struct ForceCorrection {
    inner: FfmpegEngine,
    measures: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl loudnorm_core::engine::Engine for ForceCorrection {
    async fn probe(&self, input: &Path) -> Result<loudnorm_core::engine::Probe, EngineError> {
        self.inner.probe(input).await
    }

    async fn measure(
        &self,
        input: &Path,
        p: &loudnorm_core::engine::LoudnormParams,
        cancel: &CancellationToken,
    ) -> Result<loudnorm_core::engine::Measurement, EngineError> {
        let n = self
            .measures
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut m = self.inner.measure(input, p, cancel).await?;
        if n == 0 {
            // Planned peak −1.5 dBTP: inside the verify window (D-34).
            m.input_tp = m.input_i - p.i + p.tp - 0.5;
        } else {
            // The encode "measures" 2 LU quiet: one correction is due.
            m.input_i = p.i - 2.0;
            m.input_tp = p.tp - 4.0;
        }
        Ok(m)
    }

    async fn normalize(
        &self,
        job: &loudnorm_core::engine::NormalizeJob,
        progress: &tokio::sync::mpsc::Sender<f32>,
        cancel: &CancellationToken,
    ) -> Result<loudnorm_core::engine::Measurement, EngineError> {
        self.inner.normalize(job, progress, cancel).await
    }

    async fn self_check(&self) -> Result<loudnorm_core::engine::EngineInfo, EngineError> {
        self.inner.self_check().await
    }
}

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
    let journal = Journal::open(common::test_lock(), PathBuf::from(journal_path));
    let real = FfmpegEngine::new(ffmpeg, ffprobe).with_spawn_observer(journal.clone());
    let engine: Arc<dyn loudnorm_core::engine::Engine> = if std::env::var_os(CORRECT_ENV).is_some()
    {
        Arc::new(ForceCorrection {
            inner: real,
            measures: Default::default(),
        })
    } else {
        Arc::new(real)
    };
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
        let j = Journal::open(common::test_lock(), &journal_path);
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

    let report = journal::sweep(common::test_lock(), &journal_path, &ffmpeg);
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
        journal::sweep(common::test_lock(), &journal_path, &ffmpeg),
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
    let j = Journal::open(common::test_lock(), &journal_path);
    j.add_process(pid, &ffmpeg);
    j.add_temp(&out);
    // This test process is alive too, but is not ffmpeg.
    j.add_process(std::process::id(), &ffmpeg);
    drop(j);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !out.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }

    let report = journal::sweep(common::test_lock(), &journal_path, &ffmpeg);
    eprintln!("sweep: {report:?}");
    let status = orphan.wait().unwrap();
    assert!(!status.success(), "ffmpeg was killed: {status:?}");
    assert_eq!(report.killed, [pid]);
    assert_eq!(report.ignored_pids, [std::process::id()]);
    assert!(!out.exists());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

/// The review's journal bug: during a correction the first encode's temp
/// file must stay journaled. Kill the app during the corrected encode; the
/// sweep must remove both temp files.
#[test]
fn sweep_after_a_force_quit_during_a_correction() {
    let Some((ffmpeg, _)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let journal_path = data.path().join(journal::FILE_NAME);
    let tone = dir.path().join("tone.flac");
    ok(fixtures::long_tone(&ffmpeg, &tone, 11.0 * 60.0));
    let input = dir.path().join("long.mp3");
    let st = Command::new(&ffmpeg)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"])
        .arg(&tone)
        .args(["-c:a", "libmp3lame", "-b:a", "128k"])
        .arg(&input)
        .status()
        .unwrap();
    assert!(st.success());
    std::fs::remove_file(&tone).unwrap();

    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["fake_app", "--exact", "--nocapture", "--test-threads=1"])
        .env(INPUT_ENV, &input)
        .env(JOURNAL_ENV, &journal_path)
        .env(CORRECT_ENV, "1")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();

    // Wait for the corrected encode: two temp files listed and on disk.
    let deadline = Instant::now() + Duration::from_secs(180);
    let temps = loop {
        let t = Journal::open(common::test_lock(), &journal_path).temp_files();
        if t.len() == 2 && t.iter().all(|p| p.is_file()) {
            break t;
        }
        if Instant::now() > deadline {
            let _ = app.kill();
            panic!("the fake app never reached the correction");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    app.kill().unwrap();
    app.wait().unwrap();
    assert!(temps.iter().all(|t| t.exists()), "the force-quit left both");

    let report = journal::sweep(common::test_lock(), &journal_path, &ffmpeg);
    eprintln!("sweep: {report:?}");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let mut deleted = report.deleted.clone();
    deleted.sort();
    let mut want = temps.clone();
    want.sort();
    assert_eq!(deleted, want);
    for pid in report.killed.iter().chain(&report.ignored_pids) {
        assert!(
            procs::wait_gone(*pid, Duration::from_secs(5)).is_some(),
            "ffmpeg {pid} outlived the sweep"
        );
    }
    assert!(pipe::partials(dir.path()).is_empty());
    assert!(input.is_file());
}

/// The owner sweep (P6 review): a bundled-engine process whose app is dead
/// or a zombie is killed; one whose app lives, one without the variable,
/// and one running another copy of the program are left alone. The
/// stand-ins are copies of the real engine running a real-time null encode
/// (until killed).
#[cfg(unix)]
#[test]
fn orphaned_engines_are_found_by_their_owner() {
    use std::process::Child;

    let Some((ffmpeg, _)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let bundled = dir.path().join("ffmpeg");
    let other = dir.path().join("other-tool");
    std::fs::copy(&ffmpeg, &bundled).unwrap();
    std::fs::copy(&ffmpeg, &other).unwrap();

    let mut dead = Command::new("true").spawn().unwrap();
    dead.wait().unwrap();
    // Exits at once and is never reaped: a zombie.
    let mut zombie = Command::new("true").spawn().unwrap();
    let mut live = Command::new("sleep").arg("60").spawn().unwrap();
    let engine = |exe: &Path, owner: Option<u32>| -> Child {
        let mut c = Command::new(exe);
        c.args([
            "-nostdin", "-re", "-f", "lavfi", "-i", "sine", "-f", "null", "-",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        match owner {
            Some(o) => c.env(loudnorm_core::engine::OWNER_ENV, o.to_string()),
            None => c.env_remove(loudnorm_core::engine::OWNER_ENV),
        };
        c.spawn().unwrap()
    };
    let mut dead_owner = engine(&bundled, Some(dead.id()));
    let mut zombie_owner = engine(&bundled, Some(zombie.id()));
    let mut live_owner = engine(&bundled, Some(live.id()));
    let mut no_owner = engine(&bundled, None);
    let mut other_exe = engine(&other, Some(dead.id()));
    std::thread::sleep(Duration::from_millis(500));
    for c in [
        &mut dead_owner,
        &mut zombie_owner,
        &mut live_owner,
        &mut no_owner,
        &mut other_exe,
    ] {
        assert!(c.try_wait().unwrap().is_none(), "the stand-in runs");
    }

    let r = journal::sweep(
        common::test_lock(),
        &dir.path().join(journal::FILE_NAME),
        &bundled,
    );
    let mut orphans = r.orphans.clone();
    orphans.sort_unstable();
    let mut expected = vec![dead_owner.id(), zombie_owner.id()];
    expected.sort_unstable();
    let ok = orphans == expected && r.errors.is_empty();
    // SIGKILL lands a moment later.
    let exited = |c: &mut Child| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if c.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    };
    let killed = [&mut dead_owner, &mut zombie_owner].map(exited);
    let spared =
        [&mut live_owner, &mut no_owner, &mut other_exe].map(|c| c.try_wait().unwrap().is_none());
    for c in [
        &mut dead_owner,
        &mut zombie_owner,
        &mut live_owner,
        &mut no_owner,
        &mut other_exe,
        &mut live,
    ] {
        let _ = c.kill();
        let _ = c.wait();
    }
    let _ = zombie.wait();
    assert!(ok, "orphans {orphans:?}, expected {expected:?}: {r:?}");
    assert_eq!(killed, [true, true], "dead and zombie owners: killed");
    assert_eq!(
        spared,
        [true, true, true],
        "live owner, no variable, other exe: spared"
    );
}
