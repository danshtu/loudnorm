//! [`FfmpegEngine`]: the [`Engine`] backed by the pinned `ffmpeg`/`ffprobe`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Instant;

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::loudnorm_json::{self, JsonError};
use super::progress::Progress;
use super::{
    Engine, EngineError, EngineInfo, LoudnormParams, Measurement, NormalizeJob,
    PINNED_FFMPEG_VERSION, Probe, STDERR_TAIL_MAX, probe, process,
};

/// Runs the pinned FFmpeg binaries as child processes.
#[derive(Debug, Clone)]
pub struct FfmpegEngine {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

impl FfmpegEngine {
    /// Uses these two executables. Nothing is checked until the first call;
    /// call [`Engine::self_check`] at launch.
    pub fn new(ffmpeg: impl Into<PathBuf>, ffprobe: impl Into<PathBuf>) -> Self {
        Self {
            ffmpeg: ffmpeg.into(),
            ffprobe: ffprobe.into(),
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

/// Arguments of the measure pass (build plan §4, step 2).
pub(crate) fn measure_args(input: &Path, p: &LoudnormParams) -> Vec<OsString> {
    let filter = format!(
        "loudnorm=I={}:TP={}:LRA={}:print_format=json",
        num(p.i),
        num(p.tp),
        num(p.lra)
    );
    let mut args = os(&["-hide_banner", "-nostdin", "-i"]);
    args.push(input.into());
    args.extend(os(&["-map", "0:a:0", "-af", &filter, "-f", "null", "-"]));
    args
}

/// Arguments of the normalize pass (build plan §4, step 3).
pub(crate) fn normalize_args(job: &NormalizeJob) -> Vec<OsString> {
    let p = &job.params;
    let m = &job.measured;
    // Clamped to the ranges loudnorm accepts (FFmpeg 9.1), so an extreme
    // but finite measurement cannot make ffmpeg reject the filter.
    let filter = format!(
        "loudnorm=I={}:TP={}:LRA={}:measured_I={}:measured_TP={}:measured_LRA={}:\
         measured_thresh={}:offset={}:linear=true:print_format=json",
        num(p.i),
        num(p.tp),
        num(p.lra),
        num(m.input_i.clamp(-99.0, 0.0)),
        num(m.input_tp.clamp(-99.0, 99.0)),
        num(m.input_lra.clamp(0.0, 99.0)),
        num(m.input_thresh.clamp(-99.0, 0.0)),
        num(m.target_offset.clamp(-99.0, 99.0)),
    );
    let mut args = os(&["-hide_banner", "-nostdin", "-i"]);
    args.push(job.input.as_os_str().to_owned());
    args.extend(os(&["-map", "0:a:0", "-map_metadata", "0", "-af", &filter]));
    args.extend(os(&["-ar", &job.sample_rate.to_string()]));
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

/// Formats a number for a filter argument. `Display` for `f64` is
/// locale-independent and never uses exponent notation; three decimals are
/// more than loudnorm's two.
fn num(v: f64) -> String {
    let s = format!("{:.3}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// The last [`STDERR_TAIL_MAX`] bytes of `bytes`, as text, starting at a
/// character boundary.
fn tail_string(bytes: &[u8]) -> String {
    let start = bytes.len().saturating_sub(STDERR_TAIL_MAX);
    let text = String::from_utf8_lossy(&bytes[start..]);
    // A multi-byte character cut at `start` shows as U+FFFD; drop it.
    text.trim_start_matches('\u{FFFD}').to_owned()
}

/// Reads a whole pipe, keeping only the last `2 * STDERR_TAIL_MAX` bytes in
/// memory.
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

/// How a finished child ended.
struct Finished {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr_tail: String,
}

/// What to do with the child's stdout.
enum Stdout {
    /// Collect it (ffprobe JSON, `-version` text).
    Collect,
    /// Parse `-progress` lines and send percentages.
    Progress(Option<Progress>, mpsc::Sender<f32>),
}

/// Runs one engine command to completion, or until `cancel` fires. On
/// cancel the child is killed and reaped before returning.
async fn run(
    program: &Path,
    args: &[OsString],
    stdout: Stdout,
    cancel: Option<&CancellationToken>,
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

    let stderr = child.stderr.take().expect("stderr is piped");
    let stderr_task = tokio::spawn(read_tail(stderr));
    let out = child.stdout.take().expect("stdout is piped");

    let stdout_task = tokio::spawn(async move {
        match stdout {
            Stdout::Collect => read_tail(out).await,
            Stdout::Progress(mut state, tx) => {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Some(p) = state.as_mut() else { continue };
                    if let Some(pct) = p.line(&line, Instant::now()) {
                        if p.finished() {
                            // The final 100 must arrive; the receiver may
                            // be gone, which is fine.
                            let _ = tx.send(pct).await;
                        } else {
                            // Never block ffmpeg on a slow receiver.
                            let _ = tx.try_send(pct);
                        }
                    }
                }
                Vec::new()
            }
        }
    });

    let never = CancellationToken::new();
    let cancel = cancel.unwrap_or(&never);
    let status = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            let _ = child.start_kill();
            // Await the exit so the process is gone before we return.
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(EngineError::Cancelled);
        }
        status = child.wait() => status,
    };
    // Both pipes reach EOF once the child has exited.
    let stdout = stdout_task.await.unwrap_or_default();
    let status = status.map_err(EngineError::Spawn)?;
    let stderr = stderr_task.await.unwrap_or_default();
    Ok(Finished {
        status,
        stdout,
        stderr_tail: tail_string(&stderr),
    })
}

/// Turns a finished ffmpeg loudnorm run into a [`Measurement`].
fn loudnorm_result(f: Finished) -> Result<Measurement, EngineError> {
    if !f.status.success() {
        return Err(EngineError::Failed {
            code: f.status.code(),
            stderr_tail: f.stderr_tail,
        });
    }
    match loudnorm_json::parse_last(&f.stderr_tail) {
        Ok(m) if m.input_i == f64::NEG_INFINITY => Err(EngineError::Silent),
        Ok(m) => Ok(m),
        Err(JsonError::NotFound | JsonError::BadField(_)) => Err(EngineError::Parse {
            what: "loudnorm JSON",
            stderr_tail: f.stderr_tail,
        }),
    }
}

/// Reads `<name> version <v> ...` from the first line of `-version`.
fn parse_version(name: &str, stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let rest = text.lines().next()?.strip_prefix(name)?.trim_start();
    let v = rest.strip_prefix("version")?.split_whitespace().next()?;
    Some(v.to_owned())
}

async fn version(program: &Path, name: &'static str) -> Result<String, EngineError> {
    let f = run(
        program,
        &[OsString::from("-version")],
        Stdout::Collect,
        None,
    )
    .await?;
    if !f.status.success() {
        return Err(EngineError::Failed {
            code: f.status.code(),
            stderr_tail: f.stderr_tail,
        });
    }
    parse_version(name, &f.stdout).ok_or(EngineError::Parse {
        what: "engine version",
        stderr_tail: f.stderr_tail,
    })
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
        let f = run(&self.ffprobe, &args, Stdout::Collect, None).await?;
        if !f.status.success() {
            return Err(EngineError::Failed {
                code: f.status.code(),
                stderr_tail: f.stderr_tail,
            });
        }
        probe::parse(&String::from_utf8_lossy(&f.stdout)).ok_or(EngineError::Parse {
            what: "ffprobe JSON",
            stderr_tail: f.stderr_tail,
        })
    }

    async fn measure(
        &self,
        input: &Path,
        p: &LoudnormParams,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError> {
        let args = measure_args(input, p);
        let f = run(&self.ffmpeg, &args, Stdout::Collect, Some(cancel)).await?;
        loudnorm_result(f)
    }

    async fn normalize(
        &self,
        job: &NormalizeJob,
        progress: &mpsc::Sender<f32>,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError> {
        if !job.measured.input_i.is_finite() {
            return Err(EngineError::Silent);
        }
        let args = normalize_args(job);
        let state = Progress::new(job.duration);
        let f = run(
            &self.ffmpeg,
            &args,
            Stdout::Progress(state, progress.clone()),
            Some(cancel),
        )
        .await?;
        loudnorm_result(f)
    }

    async fn self_check(&self) -> Result<EngineInfo, EngineError> {
        let ffmpeg_version = version(&self.ffmpeg, "ffmpeg").await?;
        let ffprobe_version = version(&self.ffprobe, "ffprobe").await?;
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
    use crate::engine::NormalizationType;

    #[test]
    fn numbers_are_plain_decimals() {
        assert_eq!(num(-14.0), "-14");
        assert_eq!(num(-23.456_78), "-23.457");
        assert_eq!(num(0.000_01), "0");
        assert_eq!(num(-0.000_1), "0");
        assert_eq!(num(11.5), "11.5");
        assert_eq!(num(1e-7), "0");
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
                "-f",
                "null",
                "-",
            ]
        );
    }

    #[test]
    fn normalize_command() {
        let job = NormalizeJob {
            input: "in.flac".into(),
            output: "out.flac".into(),
            params: LoudnormParams {
                i: -14.0,
                tp: -1.0,
                lra: 11.0,
            },
            measured: Measurement {
                input_i: -25.13,
                input_tp: -15.14,
                input_lra: 0.0,
                input_thresh: -35.13,
                target_offset: 0.01,
                output_i: None,
                output_tp: None,
                normalization_type: Some(NormalizationType::Dynamic),
            },
            sample_rate: 44_100,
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
                "loudnorm=I=-14:TP=-1:LRA=11:measured_I=-25.13:measured_TP=-15.14:\
                 measured_LRA=0:measured_thresh=-35.13:offset=0.01:linear=true:print_format=json",
                "-ar",
                "44100",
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
    }
}
