//! [`FfmpegEngine`]: the [`Engine`] backed by the pinned `ffmpeg`/`ffprobe`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::loudnorm_json;
use super::progress::Progress;
use super::{
    Engine, EngineError, EngineInfo, LoudnormParams, Measurement, NormalizationType, NormalizeJob,
    PINNED_FFMPEG_VERSION, Probe, STDERR_TAIL_MAX, SpawnKind, SpawnObserver, count_decode_errors,
    probe, process,
};

/// ffprobe output larger than this is refused ([`EngineError::Parse`]).
/// Real files stay far below it, even with large embedded tags.
pub const STDOUT_MAX: usize = 16 * 1024 * 1024;

/// One EBU R128 gating block: shorter inputs have no integrated loudness.
const MIN_MEASURABLE_US: i64 = 400_000;

/// Runs the pinned FFmpeg binaries as child processes.
#[derive(Clone)]
pub struct FfmpegEngine {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    observer: Option<Arc<dyn SpawnObserver>>,
}

impl std::fmt::Debug for FfmpegEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegEngine")
            .field("ffmpeg", &self.ffmpeg)
            .field("ffprobe", &self.ffprobe)
            .field("observer", &self.observer.is_some())
            .finish()
    }
}

impl FfmpegEngine {
    /// Uses these two executables. Nothing is checked until the first call;
    /// call [`Engine::self_check`] at launch.
    pub fn new(ffmpeg: impl Into<PathBuf>, ffprobe: impl Into<PathBuf>) -> Self {
        Self {
            ffmpeg: ffmpeg.into(),
            ffprobe: ffprobe.into(),
            observer: None,
        }
    }

    /// Reports every child this engine starts and ends to `observer` (for
    /// the crash journal, D-07).
    #[must_use]
    pub fn with_spawn_observer(mut self, observer: Arc<dyn SpawnObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    fn spawned(&self, exe: &Path, kind: SpawnKind) -> Observe<'_> {
        Observe {
            observer: self.observer.as_deref(),
            exe: exe.to_owned(),
            kind,
        }
    }

    /// Uses `ffmpeg` and `ffprobe` (with `.exe` on Windows) in `dir`.
    pub fn in_dir(dir: &Path) -> Self {
        let exe = std::env::consts::EXE_SUFFIX;
        Self::new(
            dir.join(format!("ffmpeg{exe}")),
            dir.join(format!("ffprobe{exe}")),
        )
    }

    /// The `ffmpeg` executable.
    pub fn ffmpeg(&self) -> &Path {
        &self.ffmpeg
    }

    /// The `ffprobe` executable.
    pub fn ffprobe(&self) -> &Path {
        &self.ffprobe
    }
}

/// Arguments of the measure pass (module docs, step 1).
pub(crate) fn measure_args(input: &Path, p: &LoudnormParams) -> Vec<OsString> {
    let filter = format!(
        "loudnorm=I={}:TP={}:LRA={}:print_format=json",
        num(p.i),
        num(p.tp),
        num(p.lra)
    );
    let mut args = os(&["-hide_banner", "-nostdin", "-i"]);
    args.push(input.into());
    args.extend(os(&[
        "-map",
        "0:a:0",
        "-af",
        &filter,
        "-progress",
        "pipe:1",
        "-nostats",
        "-f",
        "null",
        "-",
    ]));
    args
}

/// Arguments of the normalize pass (module docs, step 2).
pub(crate) fn normalize_args(job: &NormalizeJob) -> Vec<OsString> {
    let filter = format!("volume={}dB", num(job.gain.gain_db));
    let mut args = os(&["-hide_banner", "-nostdin", "-i"]);
    args.push(job.input.as_os_str().to_owned());
    args.extend(os(&["-map", "0:a:0", "-map_metadata", "0", "-af", &filter]));
    args.extend(job.codec_args.iter().cloned());
    args.extend(job.container_args.iter().cloned());
    // `-stats_period` makes -progress report every 0.1 s (default 0.5 s);
    // the rate limit in `progress` still applies.
    args.extend(os(&[
        "-progress",
        "pipe:1",
        "-nostats",
        "-stats_period",
        "0.1",
        "-y",
    ]));
    args.push(job.output.as_os_str().to_owned());
    args
}

/// Formats a number for a filter argument: plain decimal, at most three
/// places, never exponent notation. Rust's formatting is locale-independent.
fn num(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// The end of `bytes` as text: at most [`STDERR_TAIL_MAX`] bytes **after**
/// lossy UTF-8 conversion, starting at a character boundary.
fn tail_string(bytes: &[u8]) -> String {
    let start = bytes.len().saturating_sub(STDERR_TAIL_MAX);
    let text = String::from_utf8_lossy(&bytes[start..]);
    // Each invalid byte becomes a 3-byte U+FFFD, so the text can be longer
    // than its bytes; cut again at a character boundary.
    let mut cut = text.len().saturating_sub(STDERR_TAIL_MAX);
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    // A multi-byte character cut at `start` shows as U+FFFD; drop it.
    text[cut..].trim_start_matches('\u{FFFD}').to_owned()
}

/// Reads a whole pipe, keeping only the last `2 * STDERR_TAIL_MAX` bytes.
async fn read_tail(mut r: impl AsyncRead + Unpin) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                kept.extend_from_slice(&buf[..n]);
                if kept.len() > 2 * STDERR_TAIL_MAX {
                    kept.drain(..kept.len() - STDERR_TAIL_MAX);
                }
            }
        }
    }
    kept
}

/// Reads a whole pipe, up to `max` bytes. Beyond that it keeps draining (so
/// the child never blocks) and returns `None`.
async fn read_all(mut r: impl AsyncRead + Unpin, max: usize) -> Option<Vec<u8>> {
    let mut all = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    let mut overflow = false;
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) if overflow || all.len() + n > max => {
                overflow = true;
                all = Vec::new();
            }
            Ok(n) => all.extend_from_slice(&buf[..n]),
        }
    }
    (!overflow).then_some(all)
}

/// How a finished child ended.
struct Finished {
    status: ExitStatus,
    /// `None` if stdout exceeded [`STDOUT_MAX`].
    stdout: Option<Vec<u8>>,
    stderr_tail: String,
}

impl Finished {
    /// `Failed` unless the child exited successfully.
    fn check(self) -> Result<Self, EngineError> {
        if self.status.success() {
            Ok(self)
        } else {
            Err(EngineError::Failed {
                code: self.status.code(),
                stderr_tail: self.stderr_tail,
            })
        }
    }

    fn parse_error(self, what: &'static str) -> EngineError {
        EngineError::Parse {
            what,
            stderr_tail: self.stderr_tail,
        }
    }
}

/// What to do with the child's stdout.
enum Stdout {
    /// Collect all of it, up to [`STDOUT_MAX`] (ffprobe JSON, `-version`).
    All,
    /// Keep the end (`-progress` blocks of a measure pass).
    Tail,
    /// Parse `-progress` lines and send percentages, never blocking.
    Progress(Option<Progress>, mpsc::Sender<f32>),
}

/// Who to tell about a child started by [`run`].
struct Observe<'a> {
    observer: Option<&'a dyn SpawnObserver>,
    exe: PathBuf,
    kind: SpawnKind,
}

/// Calls [`SpawnObserver::ended`] when dropped: on every way out of [`run`],
/// including a dropped future.
struct Ended<'a> {
    observer: &'a dyn SpawnObserver,
    pid: u32,
    exe: &'a Path,
    kind: SpawnKind,
}

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        self.observer.ended(self.pid, self.exe, self.kind);
    }
}

/// Runs one engine command to completion, or until `cancel` fires. Every
/// await after the spawn is inside the cancel `select!`; on cancel the child
/// is killed and reaped before returning.
async fn run(
    program: &Path,
    args: &[OsString],
    stdout: Stdout,
    cancel: Option<&CancellationToken>,
    observe: Observe<'_>,
) -> Result<Finished, EngineError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(EngineError::Cancelled);
    }
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = process::spawn(cmd).await.map_err(EngineError::Spawn)?;
    let _ended = match (observe.observer, child.id()) {
        (Some(observer), Some(pid)) => {
            observer.started(pid, &observe.exe, observe.kind);
            Some(Ended {
                observer,
                pid,
                exe: &observe.exe,
                kind: observe.kind,
            })
        }
        _ => None,
    };

    let stderr = child.stderr.take().expect("stderr is piped");
    let stderr_task = tokio::spawn(read_tail(stderr));
    let out = child.stdout.take().expect("stdout is piped");
    let progress_tx = match &stdout {
        Stdout::Progress(_, tx) => Some(tx.clone()),
        _ => None,
    };
    let stdout_task = tokio::spawn(async move {
        match stdout {
            Stdout::All => (read_all(out, STDOUT_MAX).await, None),
            Stdout::Tail => (Some(read_tail(out).await), None),
            Stdout::Progress(mut state, tx) => {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(pct) = state.as_mut().and_then(|p| p.line(&line, Instant::now())) {
                        // Never wait for the receiver: a full or unread
                        // channel must not hold up ffmpeg or this call.
                        let _ = tx.try_send(pct);
                    }
                }
                (Some(Vec::new()), state)
            }
        }
    });
    let stdout_abort = stdout_task.abort_handle();
    let stderr_abort = stderr_task.abort_handle();

    let never = CancellationToken::new();
    let cancel = cancel.unwrap_or(&never);
    let work = async {
        let status = child.wait().await;
        // Both pipes reach EOF once the child has exited.
        let (stdout, state) = stdout_task.await.unwrap_or((None, None));
        let stderr = stderr_task.await.unwrap_or_default();
        (status, stdout, state, stderr)
    };
    let (status, stdout, state, stderr) = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            let _ = child.start_kill();
            // Await the exit so the process is gone (reaped) before we return.
            let _ = child.wait().await;
            stdout_abort.abort();
            stderr_abort.abort();
            return Err(EngineError::Cancelled);
        }
        r = work => r,
    };
    let status = status.map_err(EngineError::Spawn)?;
    // The closing 100 only after a successful exit, best-effort.
    if status.success()
        && let (Some(mut p), Some(tx)) = (state, progress_tx)
        && let Some(pct) = p.finish()
    {
        let _ = tx.try_send(pct);
    }
    Ok(Finished {
        status,
        stdout,
        stderr_tail: tail_string(&stderr),
    })
}

/// The last `out_time_us` in `-progress` output, in microseconds.
fn last_out_time_us(progress: &[u8]) -> Option<i64> {
    String::from_utf8_lossy(progress)
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("out_time_us=")?.parse().ok())
}

/// Turns a finished measure pass into a [`Measurement`].
fn measure_result(f: Finished) -> Result<Measurement, EngineError> {
    let f = f.check()?;
    let Ok(mut m) = loudnorm_json::parse_last(&f.stderr_tail) else {
        return Err(f.parse_error("loudnorm JSON"));
    };
    if m.input_i == f64::NEG_INFINITY {
        let decoded = f.stdout.as_deref().and_then(last_out_time_us);
        return Err(match decoded {
            Some(us) if us < MIN_MEASURABLE_US => EngineError::TooShort,
            _ => EngineError::Silent,
        });
    }
    // NaN or +inf loudness, or a NaN / +inf peak, is nothing a gain can be
    // planned from.
    if !m.input_i.is_finite() || m.input_tp.is_nan() || m.input_tp == f64::INFINITY {
        return Err(f.parse_error("loudnorm JSON (not a finite loudness)"));
    }
    m.decode_errors = count_decode_errors(&f.stderr_tail, true);
    Ok(m)
}

/// Reads `<name> version <v> ...` from the first line of `-version`.
fn parse_version(name: &str, stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let rest = text.lines().next()?.strip_prefix(name)?.trim_start();
    let v = rest.strip_prefix("version")?.split_whitespace().next()?;
    Some(v.to_owned())
}

async fn version(
    program: &Path,
    name: &'static str,
    observe: Observe<'_>,
) -> Result<String, EngineError> {
    let f = run(
        program,
        &[OsString::from("-version")],
        Stdout::All,
        None,
        observe,
    )
    .await?
    .check()?;
    match f.stdout.as_deref().and_then(|out| parse_version(name, out)) {
        Some(v) => Ok(v),
        None => Err(f.parse_error("engine version")),
    }
}

#[async_trait]
impl Engine for FfmpegEngine {
    async fn probe(&self, input: &Path) -> Result<Probe, EngineError> {
        let mut args = os(&[
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ]);
        args.push(input.into());
        let observe = self.spawned(&self.ffprobe, SpawnKind::Probe);
        let f = run(&self.ffprobe, &args, Stdout::All, None, observe)
            .await?
            .check()?;
        let parsed = f
            .stdout
            .as_deref()
            .and_then(|out| probe::parse(&String::from_utf8_lossy(out)));
        match parsed {
            Some(p) => Ok(p),
            None => Err(f.parse_error("ffprobe JSON")),
        }
    }

    async fn measure(
        &self,
        input: &Path,
        p: &LoudnormParams,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError> {
        let args = measure_args(input, p);
        let observe = self.spawned(&self.ffmpeg, SpawnKind::Measure);
        let f = run(&self.ffmpeg, &args, Stdout::Tail, Some(cancel), observe).await?;
        measure_result(f)
    }

    async fn normalize(
        &self,
        job: &NormalizeJob,
        progress: &mpsc::Sender<f32>,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError> {
        if job.measured.input_i == f64::NEG_INFINITY {
            return Err(EngineError::Silent);
        }
        if !job.gain.gain_db.is_finite() {
            return Err(EngineError::Parse {
                what: "gain plan (not finite)",
                stderr_tail: String::new(),
            });
        }
        let args = normalize_args(job);
        let state = Progress::new(job.duration);
        let f = run(
            &self.ffmpeg,
            &args,
            Stdout::Progress(state, progress.clone()),
            Some(cancel),
            self.spawned(&self.ffmpeg, SpawnKind::Normalize),
        )
        .await?
        .check()?;
        Ok(Measurement {
            output_i: Some(job.gain.expected_i),
            output_tp: Some(job.gain.expected_tp),
            normalization_type: Some(NormalizationType::Linear),
            decode_errors: count_decode_errors(&f.stderr_tail, false),
            ..job.measured
        })
    }

    async fn self_check(&self) -> Result<EngineInfo, EngineError> {
        let ffmpeg_version = version(
            &self.ffmpeg,
            "ffmpeg",
            self.spawned(&self.ffmpeg, SpawnKind::Version),
        )
        .await?;
        let ffprobe_version = version(
            &self.ffprobe,
            "ffprobe",
            self.spawned(&self.ffprobe, SpawnKind::Version),
        )
        .await?;
        for found in [&ffmpeg_version, &ffprobe_version] {
            if found != PINNED_FFMPEG_VERSION {
                return Err(EngineError::VersionMismatch {
                    expected: PINNED_FFMPEG_VERSION,
                    found: found.clone(),
                });
            }
        }
        Ok(EngineInfo {
            ffmpeg_version,
            ffprobe_version,
            ffmpeg: self.ffmpeg.clone(),
            ffprobe: self.ffprobe.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;
    use crate::engine::{GainPlan, plan_gain};

    fn measurement(i: f64, tp: f64) -> Measurement {
        Measurement {
            input_i: i,
            input_tp: tp,
            input_lra: 0.0,
            input_thresh: i - 10.0,
            target_offset: 0.0,
            output_i: None,
            output_tp: None,
            normalization_type: None,
            decode_errors: 0,
        }
    }

    #[test]
    fn numbers_are_plain_decimals() {
        assert_eq!(num(-14.0), "-14");
        assert_eq!(num(-23.456_78), "-23.457");
        assert_eq!(num(0.000_01), "0");
        assert_eq!(num(-0.000_1), "0");
        assert_eq!(num(11.5), "11.5");
        assert_eq!(num(100.0), "100");
        assert_eq!(num(1e-7), "0");
        assert_eq!(num(1e7), "10000000");
    }

    #[test]
    fn measure_command() {
        let p = LoudnormParams {
            i: -14.0,
            tp: -1.0,
            lra: 11.0,
        };
        let args = measure_args(Path::new("a b;'c'.wav"), &p);
        let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        assert_eq!(
            args,
            [
                "-hide_banner",
                "-nostdin",
                "-i",
                "a b;'c'.wav",
                "-map",
                "0:a:0",
                "-af",
                "loudnorm=I=-14:TP=-1:LRA=11:print_format=json",
                "-progress",
                "pipe:1",
                "-nostats",
                "-f",
                "null",
                "-",
            ]
        );
    }

    #[test]
    fn normalize_command() {
        let measured = measurement(-25.13, -15.14);
        let job = NormalizeJob {
            input: "in.flac".into(),
            output: "out.flac".into(),
            measured,
            gain: GainPlan {
                gain_db: 11.13,
                limited_by_peak: false,
                expected_i: -14.0,
                expected_tp: -4.01,
            },
            duration: Some(1.0),
            codec_args: os(&["-c:a", "flac"]),
            container_args: os(&["-f", "flac"]),
        };
        let args = normalize_args(&job);
        let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        assert_eq!(
            args,
            [
                "-hide_banner",
                "-nostdin",
                "-i",
                "in.flac",
                "-map",
                "0:a:0",
                "-map_metadata",
                "0",
                "-af",
                "volume=11.13dB",
                "-c:a",
                "flac",
                "-f",
                "flac",
                "-progress",
                "pipe:1",
                "-nostats",
                "-stats_period",
                "0.1",
                "-y",
                "out.flac",
            ]
        );
        // Negative gains format the same way.
        let mut quieter = job.clone();
        quieter.gain = plan_gain(
            &measurement(-6.0, 0.5),
            &LoudnormParams {
                i: -14.0,
                tp: -1.0,
                lra: 11.0,
            },
        );
        assert!(normalize_args(&quieter).contains(&OsString::from("volume=-8dB")));
    }

    #[test]
    fn versions() {
        let out =
            b"ffmpeg version 9.1 Copyright (c) 2000-2026 the FFmpeg developers\nbuilt with gcc";
        assert_eq!(parse_version("ffmpeg", out).as_deref(), Some("9.1"));
        assert_eq!(parse_version("ffprobe", out), None);
        assert_eq!(
            parse_version("ffprobe", b"ffprobe version n6.0-1 Copyright").as_deref(),
            Some("n6.0-1")
        );
        assert_eq!(parse_version("ffmpeg", b""), None);
    }

    #[test]
    fn out_time_from_progress() {
        let p = b"out_time_us=100000\nprogress=continue\nout_time_us=300000\nout_time=00:00:00.3\nprogress=end\n";
        assert_eq!(last_out_time_us(p), Some(300_000));
        assert_eq!(last_out_time_us(b"out_time_us=N/A\n"), None);
        assert_eq!(last_out_time_us(b""), None);
    }

    #[test]
    fn stderr_tail_is_bounded() {
        let mut big = vec![b'x'; STDERR_TAIL_MAX * 3];
        big.extend_from_slice("é end".as_bytes());
        let t = tail_string(&big);
        assert!(t.len() <= STDERR_TAIL_MAX);
        assert!(t.ends_with("é end"));
        // A cut in the middle of a multi-byte character is dropped.
        let mut cut = vec![0xA9u8];
        cut.extend_from_slice(b"abc");
        assert_eq!(tail_string(&cut), "abc");
        // Invalid bytes become 3-byte U+FFFD; the cap still holds.
        let invalid = vec![0xFFu8; STDERR_TAIL_MAX * 2];
        assert!(tail_string(&invalid).len() <= STDERR_TAIL_MAX);
        let mut mixed = vec![0xFFu8; STDERR_TAIL_MAX];
        mixed.extend_from_slice(b"tail");
        let t = tail_string(&mixed);
        assert!(t.len() <= STDERR_TAIL_MAX, "{}", t.len());
        assert!(t.ends_with("tail"));
    }

    #[tokio::test]
    async fn read_all_caps_but_drains() {
        let data = vec![7u8; 1000];
        assert_eq!(read_all(&data[..], 1000).await.unwrap().len(), 1000);
        assert_eq!(read_all(&data[..], 999).await, None);
    }
}
