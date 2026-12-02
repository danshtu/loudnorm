//! Helpers shared by the engine tests.

#![allow(dead_code, reason = "each test binary uses a different subset")]

pub mod fixtures;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use loudnorm_core::engine::{FfmpegEngine, LoudnormParams};

/// The repository root.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/loudnorm-core is two levels below the root")
        .to_path_buf()
}

/// The `engine/bin/<triple>` name for this host (as in `cargo xtask`).
fn host_triple() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        _ => None,
    }
}

/// `true` when running in CI (GitHub sets `CI=true`).
pub fn in_ci() -> bool {
    std::env::var("CI").is_ok_and(|v| !v.is_empty() && v != "false" && v != "0")
}

fn locate(var: &str, name: &str) -> PathBuf {
    if let Some(p) = std::env::var_os(var) {
        return PathBuf::from(p);
    }
    let triple = host_triple().unwrap_or("unsupported-host");
    repo_root()
        .join("engine/bin")
        .join(triple)
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Paths of the pinned `ffmpeg` and `ffprobe`: `LOUDNORM_FFMPEG` /
/// `LOUDNORM_FFPROBE` if set, otherwise `engine/bin/<host-triple>/`.
///
/// If they are missing, this **panics in CI**, so engine tests fail instead
/// of silently skipping. Locally it prints how to fetch the engine and
/// returns `None`; the test then returns early.
pub fn engine_paths() -> Option<(PathBuf, PathBuf)> {
    let ffmpeg = locate("LOUDNORM_FFMPEG", "ffmpeg");
    let ffprobe = locate("LOUDNORM_FFPROBE", "ffprobe");
    if ffmpeg.is_file() && ffprobe.is_file() {
        return Some((ffmpeg, ffprobe));
    }
    let msg = format!(
        "engine not found ({} / {}). Run `cargo xtask fetch-engine`, or set \
         LOUDNORM_FFMPEG and LOUDNORM_FFPROBE.",
        ffmpeg.display(),
        ffprobe.display()
    );
    if in_ci() {
        panic!("{msg} Engine tests must not be skipped in CI.");
    }
    eprintln!("SKIPPING engine test: {msg}");
    None
}

/// The engine under test, or `None` locally when it is not installed.
pub fn engine() -> Option<FfmpegEngine> {
    engine_paths().map(|(ffmpeg, ffprobe)| FfmpegEngine::new(ffmpeg, ffprobe))
}

/// The app's default targets (streaming preset): −14 LUFS, −1 dBTP, 11 LU.
pub const STREAMING: LoudnormParams = LoudnormParams {
    i: -14.0,
    tp: -1.0,
    lra: 11.0,
};

/// Unwraps a fixture result, showing ffmpeg's error on failure.
pub fn ok<T>(r: Result<T, String>) -> T {
    r.unwrap_or_else(|e| panic!("generating a fixture failed: {e}"))
}

/// Writes an executable stand-in for an engine binary: a shell script on
/// Unix, a `.cmd` batch file on Windows. `body` is the script text after
/// the shebang / `@echo off` line.
pub fn fake_program(dir: &Path, name: &str, body: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let p = dir.join(format!("{name}.cmd"));
        std::fs::write(&p, format!("@echo off\r\n{body}\r\n")).unwrap();
        p
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
}

/// Script text that creates `marker` (for [`fake_program`]).
pub fn touch_script(marker: &Path) -> String {
    format!("echo spawned> \"{}\"", marker.display())
}

/// Script text that prints an ffmpeg `-version` banner.
pub fn version_script(name: &str, version: &str) -> String {
    format!("echo {name} version {version} Copyright the FFmpeg developers")
}

/// Process helpers built on `sysinfo`.
pub mod procs {
    use super::*;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

    /// The PID of the first running process whose command line contains
    /// `marker` (a unique temp path), polling for up to `timeout`.
    pub fn find_by_arg(marker: &str, timeout: Duration) -> Option<(u32, Option<u32>)> {
        let deadline = Instant::now() + timeout;
        let mut sys = System::new().expect("sysinfo");
        loop {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
            );
            let found = sys.processes().values().find(|p| {
                // On Linux sysinfo also lists threads; skip them (a
                // thread's "parent" is its own process).
                p.thread_kind().is_none()
                    && p.status() != ProcessStatus::Zombie
                    && p.cmd().iter().any(|a| a.to_string_lossy().contains(marker))
                    && p.name().to_string_lossy().contains("ffmpeg")
            });
            if let Some(p) = found {
                return Some((p.pid().as_u32(), p.parent().map(Pid::as_u32)));
            }
            if Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// `true` if `pid` exists and is not a zombie (a killed process may stay
    /// a zombie until its new parent reaps it).
    pub fn alive(pid: u32) -> bool {
        let pid = Pid::from_u32(pid);
        let mut sys = System::new().expect("sysinfo");
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        sys.process(pid)
            .is_some_and(|p| p.status() != ProcessStatus::Zombie)
    }

    /// `true` if `pid` exists in any state, zombies included: a process that
    /// was killed but not yet reaped still exists.
    pub fn exists(pid: u32) -> bool {
        let pid = Pid::from_u32(pid);
        let mut sys = System::new().expect("sysinfo");
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        sys.process(pid).is_some()
    }

    /// Kills `pid` (cleanup after a failed test).
    pub fn kill(pid: u32) {
        let pid = Pid::from_u32(pid);
        let mut sys = System::new().expect("sysinfo");
        sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
        if let Some(p) = sys.process(pid) {
            p.kill();
        }
    }

    /// Polls until `pid` is gone; returns how long that took, or `None` if
    /// it was still alive after `timeout`.
    pub fn wait_gone(pid: u32, timeout: Duration) -> Option<Duration> {
        let start = Instant::now();
        loop {
            if !alive(pid) {
                return Some(start.elapsed());
            }
            if start.elapsed() > timeout {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub mod fake;

/// Helpers for the pipeline tests.
pub mod pipe {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use loudnorm_core::engine::{Engine, Measurement};
    use loudnorm_core::pipeline::{self, FileEvent, FileJob, FileOutcome, JobId, PipelineCtx};
    use loudnorm_core::settings::Settings;
    use tokio_util::sync::CancellationToken;

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    /// A job with a fresh id.
    pub fn job(input: &Path, settings: Settings) -> FileJob {
        FileJob {
            id: JobId(NEXT_ID.fetch_add(1, Ordering::Relaxed)),
            input: input.to_owned(),
            settings: Arc::new(settings),
        }
    }

    /// Runs one job to the end, collecting its events.
    pub async fn run(
        engine: Arc<dyn Engine>,
        ctx: &PipelineCtx,
        input: &Path,
        settings: Settings,
    ) -> (FileOutcome, Vec<FileEvent>) {
        let mut events = Vec::new();
        let out = pipeline::run(
            job(input, settings),
            engine,
            ctx,
            CancellationToken::new(),
            |e| events.push(e),
        )
        .await;
        (out, events)
    }

    /// The output path of a `Done` outcome, panicking otherwise.
    pub fn done_output(o: &FileOutcome) -> PathBuf {
        match o {
            FileOutcome::Done { output, .. } => output.clone(),
            other => panic!("expected Done, got {other:?}"),
        }
    }

    /// Every `*.partial.*` file in `dir`.
    pub fn partials(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().contains(".partial."))
            })
            .collect()
    }

    /// Measures `path` with the engine (the re-measure the gate asks for).
    pub async fn remeasure(engine: &dyn Engine, path: &Path) -> Measurement {
        engine
            .measure(path, &super::STREAMING, &CancellationToken::new())
            .await
            .unwrap_or_else(|e| panic!("re-measuring {}: {e}", path.display()))
    }
}

/// An [`InstanceLock`](loudnorm_core::instance::InstanceLock) for tests that
/// open or sweep a journal directly. Taken once per test process, in its
/// own temp dir, and held until the process exits.
pub fn test_lock() -> &'static loudnorm_core::instance::InstanceLock {
    use std::sync::OnceLock;
    static LOCK: OnceLock<(tempfile::TempDir, loudnorm_core::instance::InstanceLock)> =
        OnceLock::new();
    &LOCK
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let lock = loudnorm_core::instance::acquire(dir.path()).unwrap();
            (dir, lock)
        })
        .1
}
