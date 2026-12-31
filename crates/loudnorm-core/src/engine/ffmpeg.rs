//! [`FfmpegEngine`]: the [`Engine`] backed by the pinned `ffmpeg`/`ffprobe`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::exe::{self, ExeFormat};
use super::loudnorm_json;
use super::progress::Progress;
use super::{
    DecodeHandle, DecodeOutcome, DecodeWaiter, Engine, EngineError, EngineInfo, LoudnormParams,
    Measurement, NormalizationType, NormalizeJob, PINNED_FFMPEG_VERSION, PinnedHashes, Probe,
    STDERR_TAIL_MAX, SpawnKind, SpawnObserver, count_decode_errors, probe, process,
};

/// How long each launch-check run may take: each `-version` and the test
/// encode. Encoding one second of audio takes well under 100 ms on any
/// machine the app runs on.
pub const SELF_TEST_TIMEOUT: Duration = Duration::from_secs(5);

/// ffprobe output larger than this is refused ([`EngineError::Parse`]).
/// Real files stay far below it, even with large embedded tags.
pub const STDOUT_MAX: usize = 16 * 1024 * 1024;

/// One EBU R128 gating block: shorter inputs have no integrated loudness.
const MIN_MEASURABLE_US: i64 = 400_000;

/// Decoder errors in the last half second of the decoded audio count as
/// "after the audio" ([`Measurement::decode_errors_tail_only`]).
const TAIL_WINDOW_US: i64 = 500_000;

/// Runs the pinned FFmpeg binaries as child processes.
#[derive(Clone)]
pub struct FfmpegEngine {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    observer: Option<Arc<dyn SpawnObserver>>,
    /// Hashes the launch check requires ([`FfmpegEngine::with_pinned_hashes`]).
    pinned: Option<PinnedHashes>,
    /// The launch check's test encode limit.
    self_test_timeout: Duration,
}

impl std::fmt::Debug for FfmpegEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegEngine")
            .field("ffmpeg", &self.ffmpeg)
            .field("ffprobe", &self.ffprobe)
            .field("observer", &self.observer.is_some())
            .field("pinned", &self.pinned)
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
            pinned: None,
            self_test_timeout: SELF_TEST_TIMEOUT,
        }
    }

    /// Changes the launch check's per-run limit (tests).
    #[must_use]
    pub fn with_self_test_timeout(mut self, limit: Duration) -> Self {
        self.self_test_timeout = limit;
        self
    }

    /// Makes [`Engine::self_check`] require these SHA-256 hashes (usually
    /// [`super::PINNED_HASHES`]). Without it, the launch check verifies the
    /// format, the version and a test encode, but not the exact build (macOS,
    /// where signing changes the binaries; tests with stand-in engines).
    #[must_use]
    pub fn with_pinned_hashes(mut self, hashes: PinnedHashes) -> Self {
        self.pinned = Some(hashes);
        self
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

/// Arguments of the live decode pass (`03` §4.1): 48 kHz stereo f32le WAV on stdout.
pub(crate) fn decode_args(input: &Path) -> Vec<OsString> {
    let mut args = os(&["-v", "error", "-nostdin", "-i"]);
    args.push(input.into());
    args.extend(os(&[
        "-map",
        "0:a:0",
        "-ac",
        "2",
        "-ar",
        "48000",
        "-c:a",
        "pcm_f32le",
        "-f",
        "wav",
        "pipe:1",
    ]));
    args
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

/// Owned version of [`Ended`] for streaming calls ([`FfmpegEngine::decode`])
/// whose child outlives the `decode()` future.
struct OwnedEnded {
    observer: Arc<dyn SpawnObserver>,
    pid: u32,
    exe: PathBuf,
    kind: SpawnKind,
}

impl Drop for OwnedEnded {
    fn drop(&mut self) {
        self.observer.ended(self.pid, &self.exe, self.kind);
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
        .env(super::OWNER_ENV, std::process::id().to_string())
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

/// [`run`] with a time limit: `Ok(None)` if the child had to be stopped
/// (it is killed and reaped before this returns).
async fn run_limited(
    program: &Path,
    args: &[OsString],
    stdout: Stdout,
    observe: Observe<'_>,
    limit: Duration,
) -> Result<Option<Finished>, EngineError> {
    let cancel = CancellationToken::new();
    let timer = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            cancel.cancel();
        })
    };
    let result = run(program, args, stdout, Some(&cancel), observe).await;
    timer.abort();
    match result {
        Ok(f) => Ok(Some(f)),
        Err(EngineError::Cancelled) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `<program> -version` within `limit` (launch check step 3).
async fn version(
    program: &Path,
    name: &'static str,
    observe: Observe<'_>,
    limit: Duration,
) -> Result<String, EngineError> {
    let args = [OsString::from("-version")];
    let Some(f) = run_limited(program, &args, Stdout::All, observe, limit).await? else {
        return Err(EngineError::Damaged {
            path: program.to_owned(),
            problem: format!("`-version` did not answer within {} ms", limit.as_millis()),
        });
    };
    let f = f.check()?;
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
        let decoded_us = f.stdout.as_deref().and_then(last_out_time_us);
        let mut m = measure_result(f)?;
        m.decoded_secs = decoded_us.map(|us| us as f64 / 1e6);
        if m.decode_errors > 0 {
            m.decode_errors_tail_only = self
                .errors_only_after_audio(input, decoded_us, cancel)
                .await?;
        }
        Ok(m)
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

    async fn decode(
        &self,
        input: &Path,
        cancel: &CancellationToken,
    ) -> Result<DecodeHandle, EngineError> {
        if cancel.is_cancelled() {
            return Err(EngineError::Cancelled);
        }
        let args = decode_args(input);
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(&args)
            .env(super::OWNER_ENV, std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = process::spawn(cmd).await.map_err(EngineError::Spawn)?;
        let ended = match (self.observer.clone(), child.id()) {
            (Some(observer), Some(pid)) => {
                observer.started(pid, &self.ffmpeg, SpawnKind::Decode);
                Some(OwnedEnded {
                    observer,
                    pid,
                    exe: self.ffmpeg.clone(),
                    kind: SpawnKind::Decode,
                })
            }
            _ => None,
        };
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let stderr_task = tokio::spawn(read_tail(stderr));
        let stderr_abort = stderr_task.abort_handle();

        // A child-specific cancel token lets `DecodeWaiter::kill_and_wait`
        // trigger the exact same kill+reap path as the caller's token.
        let local_cancel = cancel.child_token();
        let kill_trigger = local_cancel.clone();
        let engine_for_tail = self.clone();
        let input_for_tail = input.to_path_buf();

        let wait_fut = Box::pin(async move {
            let _ended = ended;
            let work = async {
                let status = child.wait().await;
                let stderr = stderr_task.await.unwrap_or_default();
                (status, stderr)
            };
            let (status, stderr) = tokio::select! {
                biased;
                () = local_cancel.cancelled() => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    stderr_abort.abort();
                    return Err(EngineError::Cancelled);
                }
                r = work => r,
            };
            let status = status.map_err(EngineError::Spawn)?;
            let stderr_tail = tail_string(&stderr);
            if !status.success() {
                return Err(EngineError::Failed {
                    code: status.code(),
                    stderr_tail,
                });
            }
            let decode_errors = count_decode_errors(&stderr_tail, true);
            let decode_errors_tail_only = if decode_errors > 0 {
                engine_for_tail
                    .decode_body_is_clean(&input_for_tail, &local_cancel)
                    .await
                    .unwrap_or(false)
            } else {
                false
            };
            Ok(DecodeOutcome {
                decode_errors,
                decode_errors_tail_only,
                stderr_tail,
            })
        });

        let waiter = DecodeWaiter::new(wait_fut, Some(Box::new(move || kill_trigger.cancel())));
        Ok(DecodeHandle::new(Box::new(stdout), waiter))
    }

    async fn self_check(&self) -> Result<EngineInfo, EngineError> {
        // 1–2. Format and hash, before anything runs (hashing reads ~20 MB:
        // off the async threads).
        let files = [
            (self.ffmpeg.clone(), self.pinned.map(|p| p.ffmpeg)),
            (self.ffprobe.clone(), self.pinned.map(|p| p.ffprobe)),
        ];
        let formats = tokio::task::spawn_blocking(move || {
            files
                .iter()
                .map(|(path, sha)| verify_file(path, *sha))
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .map_err(|e| EngineError::Spawn(std::io::Error::other(e)))??;

        // 3. Both run and are the pinned version.
        let limit = self.self_test_timeout;
        let ffmpeg_version = version(
            &self.ffmpeg,
            "ffmpeg",
            self.spawned(&self.ffmpeg, SpawnKind::Version),
            limit,
        )
        .await?;
        let ffprobe_version = version(
            &self.ffprobe,
            "ffprobe",
            self.spawned(&self.ffprobe, SpawnKind::Version),
            limit,
        )
        .await?;
        check_versions(&[&ffmpeg_version, &ffprobe_version])?;

        // 4. A tiny real encode, through the filters the passes use.
        let encode_ms = self.test_encode().await?;

        let hash = match self.pinned {
            Some(p) => format!("SHA-256 matches the pinned {} build", p.target),
            None => "SHA-256 not checked".to_owned(),
        };
        let checks = format!(
            "format ffmpeg={} ffprobe={}; {hash}; test encode ok in {encode_ms} ms",
            formats[0].name(),
            formats[1].name()
        );
        Ok(EngineInfo {
            ffmpeg_version,
            ffprobe_version,
            ffmpeg: self.ffmpeg.clone(),
            ffprobe: self.ffprobe.clone(),
            checks,
        })
    }
}

impl FfmpegEngine {
    /// After a measure pass that saw decoder errors: `true` only if all of
    /// them came from data after the audio. Two conditions, both needed:
    ///
    /// 1. **The whole audio was decoded:** the decoded length (`decoded_us`)
    ///    is within [`TAIL_WINDOW_US`] of the length the file declares in
    ///    its own headers ([`super::declared::declared_duration`]). A file
    ///    cut short or damaged over its second half decodes to less and
    ///    fails here. No declared length → `false`.
    /// 2. **No error inside it:** a second decode, stopped by an input-side
    ///    `-t` [`TAIL_WINDOW_US`] before the end, has no decoder error (the
    ///    demuxer never reaches the junk at the end).
    ///
    /// So damage confined to the last half second of the audio is the
    /// accepted risk. Anything unclear returns `false`, which keeps the
    /// cautious behaviour.
    async fn errors_only_after_audio(
        &self,
        input: &Path,
        decoded_us: Option<i64>,
        cancel: &CancellationToken,
    ) -> Result<bool, EngineError> {
        let Some(decoded_us) = decoded_us.filter(|&us| us > 3 * TAIL_WINDOW_US) else {
            return Ok(false);
        };
        let Ok(probe) = self.probe(input).await else {
            return Ok(false);
        };
        let Some(declared) = super::declared::declared_duration(input, &probe) else {
            return Ok(false);
        };
        if (declared * 1e6 - decoded_us as f64).abs() > TAIL_WINDOW_US as f64 {
            return Ok(false);
        }
        let body_secs = (decoded_us - TAIL_WINDOW_US) as f64 / 1e6;
        let mut args = os(&["-hide_banner", "-nostdin", "-t"]);
        args.push(num(body_secs).into());
        args.push("-i".into());
        args.push(input.into());
        args.extend(os(&["-map", "0:a:0", "-f", "null", "-"]));
        let observe = self.spawned(&self.ffmpeg, SpawnKind::Measure);
        let f = run(&self.ffmpeg, &args, Stdout::Tail, Some(cancel), observe).await?;
        Ok(f.status.success() && count_decode_errors(&f.stderr_tail, true) == 0)
    }

    /// Checks whether a file that logged decode errors during full decode has
    /// zero errors across its body up to `2.0 s` before its declared duration
    /// (2.0 s clears FFmpeg's FLAC/MP3 demuxer read-ahead buffer near EOF so
    /// trailing tag/padding junk at EOF doesn't falsely flag healthy files).
    async fn decode_body_is_clean(
        &self,
        input: &Path,
        cancel: &CancellationToken,
    ) -> Result<bool, EngineError> {
        const DECODE_TAIL_MARGIN_SECS: f64 = 2.0;
        let Ok(probe) = self.probe(input).await else {
            return Ok(false);
        };
        let Some(declared) = super::declared::declared_duration(input, &probe).or(probe.duration)
        else {
            return Ok(false);
        };
        if declared <= DECODE_TAIL_MARGIN_SECS * 2.5 {
            return Ok(false);
        }
        let body_secs = declared - DECODE_TAIL_MARGIN_SECS;
        let mut args = os(&["-hide_banner", "-nostdin", "-t"]);
        args.push(num(body_secs).into());
        args.push("-i".into());
        args.push(input.into());
        args.extend(os(&["-map", "0:a:0", "-f", "null", "-"]));
        let observe = self.spawned(&self.ffmpeg, SpawnKind::Decode);
        let f = run(&self.ffmpeg, &args, Stdout::Tail, Some(cancel), observe).await?;
        Ok(f.status.success() && count_decode_errors(&f.stderr_tail, true) == 0)
    }

    /// Encodes one second of a generated tone through `volume` and the
    /// `loudnorm` measurement to the null muxer, within
    /// [`SELF_TEST_TIMEOUT`]. Returns how long it took, in ms.
    async fn test_encode(&self) -> Result<u128, EngineError> {
        let damaged = |problem: String| EngineError::Damaged {
            path: self.ffmpeg.clone(),
            problem,
        };
        let args = os(&[
            "-hide_banner",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:sample_rate=48000:duration=1",
            "-af",
            "volume=-6dB,loudnorm=I=-14:TP=-1:LRA=11:print_format=json",
            "-f",
            "null",
            "-",
        ]);
        let started = Instant::now();
        let limit = self.self_test_timeout;
        let observe = self.spawned(&self.ffmpeg, SpawnKind::SelfTest);
        let Some(finished) = run_limited(&self.ffmpeg, &args, Stdout::Tail, observe, limit).await?
        else {
            return Err(damaged(format!(
                "a 1 s test encode did not finish within {} ms",
                limit.as_millis()
            )));
        };
        judge_test_encode(
            finished.status.success(),
            finished.status.code(),
            &finished.stderr_tail,
        )
        .map_err(damaged)?;
        Ok(started.elapsed().as_millis())
    }
}

/// Whether the launch check's test encode worked: a successful exit and a
/// plausible loudness for the generated tone (about −27 LUFS).
fn judge_test_encode(success: bool, code: Option<i32>, stderr: &str) -> Result<(), String> {
    if !success {
        let how = match code {
            Some(code) => format!("exit code {code}"),
            None => "killed by a signal (it crashed)".to_owned(),
        };
        return Err(format!("a 1 s test encode failed ({how}):\n{stderr}"));
    }
    match loudnorm_json::parse_last(stderr) {
        Ok(m) if m.input_i.is_finite() && (-40.0..-15.0).contains(&m.input_i) => Ok(()),
        _ => Err(format!(
            "a 1 s test encode gave no plausible loudness measurement:\n{stderr}"
        )),
    }
}

/// The pinned version check of the launch check.
fn check_versions(found: &[&str]) -> Result<(), EngineError> {
    match found.iter().find(|v| **v != PINNED_FFMPEG_VERSION) {
        Some(other) => Err(EngineError::VersionMismatch {
            expected: PINNED_FFMPEG_VERSION,
            found: (*other).to_owned(),
        }),
        None => Ok(()),
    }
}

/// The launch check of one binary before it runs: it is an executable of
/// this OS and, if `sha256` is given, exactly that build.
fn verify_file(path: &Path, sha256: Option<&str>) -> Result<ExeFormat, EngineError> {
    let damaged = |problem: String| EngineError::Damaged {
        path: path.to_owned(),
        problem,
    };
    // Not a regular file (a FIFO, a folder): damaged. Missing or
    // unreadable: the same error a spawn would give.
    let head = exe::read_head(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::InvalidData {
            damaged("it is not a regular file".to_owned())
        } else {
            EngineError::Spawn(e)
        }
    })?;
    let native = ExeFormat::native();
    match exe::detect(&head) {
        Some(f) if f == native => {}
        Some(other) => {
            return Err(damaged(format!(
                "it is {} file, not {} executable",
                other.with_article(),
                native.with_article()
            )));
        }
        None => {
            return Err(damaged(format!(
                "it is not {} executable ({} bytes)",
                native.with_article(),
                std::fs::metadata(path).map_or(0, |m| m.len())
            )));
        }
    }
    if let Some(expected) = sha256 {
        let found = exe::sha256_file(path).map_err(EngineError::Spawn)?;
        if !found.eq_ignore_ascii_case(expected) {
            return Err(damaged(format!(
                "its SHA-256 {found} is not the pinned build's {expected}"
            )));
        }
    }
    Ok(native)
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
            decode_errors_tail_only: false,
            decoded_secs: None,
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
    fn launch_check_rules() {
        assert!(check_versions(&["9.1", "9.1"]).is_ok());
        match check_versions(&["9.1", "6.1.1"]) {
            Err(EngineError::VersionMismatch { expected, found }) => {
                assert_eq!(expected, PINNED_FFMPEG_VERSION);
                assert_eq!(found, "6.1.1");
            }
            other => panic!("{other:?}"),
        }
        let json = "[Parsed_loudnorm_1 @ 0x1]\n{\n\"input_i\" : \"-27.05\",\n\
            \"input_tp\" : \"-21.00\",\n\"input_lra\" : \"0.00\",\n\
            \"input_thresh\" : \"-37.05\",\n\"output_i\" : \"-14.00\",\n\
            \"output_tp\" : \"-7.95\",\n\"output_lra\" : \"0.00\",\n\
            \"output_thresh\" : \"-24.00\",\n\"normalization_type\" : \"linear\",\n\
            \"target_offset\" : \"0.00\"\n}\n";
        assert!(judge_test_encode(true, Some(0), json).is_ok());
        // A crash (the AppImage-rewritten ffmpeg of the P5 review).
        let e = judge_test_encode(false, None, "").unwrap_err();
        assert!(e.contains("crashed"), "{e}");
        let e = judge_test_encode(false, Some(1), "Unknown filter").unwrap_err();
        assert!(
            e.contains("exit code 1") && e.contains("Unknown filter"),
            "{e}"
        );
        // Success, but nothing measured.
        assert!(judge_test_encode(true, Some(0), "").is_err());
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
