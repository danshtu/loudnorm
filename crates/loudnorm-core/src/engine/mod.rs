//! The audio engine: the pinned FFmpeg, run as a separate process.
//!
//! [`Engine`] is the frozen interface (build plan §3); [`FfmpegEngine`] is the
//! real implementation. The pipeline and queue only see the trait, so their
//! tests can use a fake engine (D-04).
//!
//! This module runs the engine, parses what it prints, reports progress and
//! cancels it. It has no pipeline logic: it does not name outputs, check
//! inputs, pick codecs or turn errors into user messages (that is P3).
//!
//! # Process control (handoff §5, decision 5)
//!
//! - **Cancel:** the child is killed and its exit is awaited before
//!   [`EngineError::Cancelled`] is returned.
//! - **Dropped futures:** every child is spawned with `kill_on_drop(true)`.
//! - **App death:** on Linux each child gets `PR_SET_PDEATHSIG(SIGKILL)`; on
//!   Windows each child is put in a process-wide Job Object with
//!   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. **macOS has no such mechanism**: an
//!   engine child can outlive a force-quit app. The crash journal and launch
//!   sweep (P3/P6, D-07) cover that gap.

mod ffmpeg;
mod loudnorm_json;
mod probe;
mod process;
mod progress;

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use ffmpeg::FfmpegEngine;

/// The FFmpeg release the app is pinned to. [`Engine::self_check`] refuses any
/// other version. A test keeps this equal to `version` in
/// `engine/engine.lock.toml`.
pub const PINNED_FFMPEG_VERSION: &str = "9.1";

/// At most this many bytes of the engine's stderr are kept for errors.
pub const STDERR_TAIL_MAX: usize = 64 * 1024;

/// What `ffprobe` reports about an input file, from its **first audio
/// stream** and its container.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    /// `true` if the file has at least one audio stream. When `false`, the
    /// stream fields below are empty or zero.
    pub has_audio: bool,
    /// FFmpeg codec name, for example `pcm_s24le`, `flac`, `mp3`, `aac`.
    pub codec: String,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Number of channels.
    pub channels: u32,
    /// FFmpeg sample format, for example `s16`, `s32`, `fltp`.
    pub sample_fmt: Option<String>,
    /// Bits per sample of the source when the codec has a fixed depth (PCM,
    /// FLAC, ALAC). `None` for lossy codecs.
    pub bits_per_sample: Option<u32>,
    /// Bit rate in bit/s: the stream's if known, otherwise the container's.
    pub bit_rate: Option<u64>,
    /// Duration in seconds: the stream's if known, otherwise the container's.
    pub duration: Option<f64>,
    /// Container format as ffprobe names it, for example `wav` or
    /// `mov,mp4,m4a,3gp,3g2,mj2`.
    pub format_name: String,
}

/// Loudness targets passed to `loudnorm` (EBU R128).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnormParams {
    /// Integrated loudness target, LUFS (`I`).
    pub i: f64,
    /// Maximum true peak, dBTP (`TP`).
    pub tp: f64,
    /// Loudness range target, LU (`LRA`).
    pub lra: f64,
}

/// How `loudnorm` processed the audio in a normalize pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalizationType {
    /// A single gain was applied (`linear=true` succeeded).
    Linear,
    /// `loudnorm` fell back to dynamic processing, usually because linear
    /// gain would have broken the true-peak ceiling. Worth logging.
    Dynamic,
}

/// The JSON `loudnorm` prints with `print_format=json`.
///
/// From a measure pass, the `input_*` values describe the source; `input_i`
/// is the "before" number. From a normalize pass, `output_i` is the "after"
/// number. Values can be infinite: silence measures `-inf`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    /// Integrated loudness of the input, LUFS.
    pub input_i: f64,
    /// True peak of the input, dBTP.
    pub input_tp: f64,
    /// Loudness range of the input, LU.
    pub input_lra: f64,
    /// Gating threshold of the input, LUFS.
    pub input_thresh: f64,
    /// Offset gain `loudnorm` suggests for the second pass, LU.
    pub target_offset: f64,
    /// Integrated loudness of the output, LUFS, when reported.
    pub output_i: Option<f64>,
    /// True peak of the output, dBTP, when reported.
    pub output_tp: Option<f64>,
    /// Linear or dynamic, when reported.
    pub normalization_type: Option<NormalizationType>,
}

/// One normalize (second) pass. P3 decides the codec and container
/// arguments; the engine passes them through unchanged.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizeJob {
    /// Source file.
    pub input: PathBuf,
    /// File to write. Overwritten if it exists (`-y`).
    pub output: PathBuf,
    /// Loudness targets.
    pub params: LoudnormParams,
    /// The measure pass result for `input`.
    pub measured: Measurement,
    /// Output sample rate (`-ar`), normally the source's: `loudnorm`
    /// resamples to 192 kHz internally.
    pub sample_rate: u32,
    /// Source duration in seconds ([`Probe::duration`]), used for progress.
    /// `None` means no progress is reported.
    pub duration: Option<f64>,
    /// Encoder arguments, for example `-c:a flac`.
    pub codec_args: Vec<OsString>,
    /// Muxer arguments, for example `-f ipod`.
    pub container_args: Vec<OsString>,
}

/// Versions reported by the engine binaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    /// `ffmpeg -version`, for example `9.1`.
    pub ffmpeg_version: String,
    /// `ffprobe -version`, for example `9.1`.
    pub ffprobe_version: String,
    /// The `ffmpeg` that was checked.
    pub ffmpeg: PathBuf,
    /// The `ffprobe` that was checked.
    pub ffprobe: PathBuf,
}

/// Why an engine call failed. P3 maps these to user messages.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The engine could not be started (missing binary, permissions).
    #[error("could not start the engine: {0}")]
    Spawn(#[source] io::Error),
    /// The cancellation token fired. The child has exited.
    #[error("cancelled")]
    Cancelled,
    /// The engine exited unsuccessfully. `code` is `None` if it was killed
    /// by a signal.
    #[error("engine failed (exit code {code:?})")]
    Failed {
        code: Option<i32>,
        /// The end of stderr, at most [`STDERR_TAIL_MAX`] bytes.
        stderr_tail: String,
    },
    /// The engine succeeded but its output could not be understood.
    #[error("could not parse {what}")]
    Parse {
        what: &'static str,
        /// The end of stderr, at most [`STDERR_TAIL_MAX`] bytes.
        stderr_tail: String,
    },
    /// `loudnorm` measured the input as silent (`-inf` LUFS); it cannot be
    /// normalized.
    #[error("the input is silent")]
    Silent,
    /// The engine is not the pinned version.
    #[error("engine version {found} found, {expected} expected")]
    VersionMismatch {
        expected: &'static str,
        found: String,
    },
}

/// The audio engine. Object-safe, so the queue can hold an
/// `Arc<dyn Engine>` and tests can substitute a fake.
#[async_trait]
pub trait Engine: Send + Sync {
    /// Reads the format of `input` (first audio stream).
    async fn probe(&self, input: &Path) -> Result<Probe, EngineError>;

    /// First pass: measures `input` with `loudnorm`. Returns
    /// [`EngineError::Silent`] if the input is silent.
    async fn measure(
        &self,
        input: &Path,
        p: &LoudnormParams,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError>;

    /// Second pass: writes the normalized file and returns the loudness of
    /// the output (`output_i`). Sends progress 0–100, monotonic, at most
    /// about 10 times a second, and 100 at the end; nothing if
    /// [`NormalizeJob::duration`] is unknown.
    async fn normalize(
        &self,
        job: &NormalizeJob,
        progress: &mpsc::Sender<f32>,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError>;

    /// Launch check: both binaries run and are [`PINNED_FFMPEG_VERSION`].
    async fn self_check(&self) -> Result<EngineInfo, EngineError>;
}
