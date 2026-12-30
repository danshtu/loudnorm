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
//! # Two passes, linear only (handoff decision 2, D-27)
//!
//! 1. **Measure:** `ffmpeg -hide_banner -nostdin -i <in> -map 0:a:0 -af
//!    loudnorm=I=..:TP=..:LRA=..:print_format=json -progress pipe:1 -nostats
//!    -f null -`. loudnorm's EBU R128 measurement gives the "before" values;
//!    `-progress` gives the decoded length, which tells "too short" from
//!    "silent".
//! 2. **Normalize:** [`plan_gain`] turns the measurement into one gain, capped
//!    so the true peak stays at least 0.1 dB under the ceiling, and ffmpeg
//!    applies it with `-af volume=<gain>dB` (plus `-map 0:a:0 -map_metadata 0`,
//!    the caller's codec and container arguments, `-progress pipe:1 -nostats
//!    -stats_period 0.1 -y <out>`). No resampling happens, so the source
//!    sample rate is untouched and no `-ar` is needed. loudnorm's own second
//!    pass is not used: it falls back to dynamic mode on its own (for example
//!    whenever the measured LRA is 0), and its dynamic output overshoots the
//!    ceiling once resampled back to the source rate.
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

pub mod declared;
pub mod exe;
mod ffmpeg;
mod loudnorm_json;
mod probe;
mod process;
mod progress;

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use async_trait::async_trait;
use tokio::io::AsyncRead;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use exe::ExeFormat;
pub use ffmpeg::{FfmpegEngine, SELF_TEST_TIMEOUT};

/// Which engine command a child process runs (see [`SpawnObserver`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpawnKind {
    /// `ffprobe` reading a file's format.
    Probe,
    /// `ffmpeg` measure pass.
    Measure,
    /// `ffmpeg` normalize pass.
    Normalize,
    /// `ffmpeg` live decode pass (48 kHz stereo f32le WAV on stdout).
    Decode,
    /// `-version` during [`Engine::self_check`].
    Version,
    /// The tiny test encode of [`Engine::self_check`].
    SelfTest,
}

/// Told about every engine child [`FfmpegEngine`] starts, so the crash
/// journal (D-07) can record its PID. Install it with
/// [`FfmpegEngine::with_spawn_observer`].
///
/// Both calls run synchronously on the task that drives the engine call, so
/// they must be quick and must not block on that task. `ended` is called
/// exactly once per `started`: when the child has exited, when it was killed
/// on cancel, or when the engine call's future is dropped (then the child is
/// being killed by `kill_on_drop` and may still exist for a moment).
pub trait SpawnObserver: Send + Sync {
    /// A child with this PID is running `exe`.
    fn started(&self, pid: u32, exe: &Path, kind: SpawnKind);
    /// The child started with this PID is done.
    fn ended(&self, pid: u32, exe: &Path, kind: SpawnKind);
}

/// Set in every engine child's environment to the app's PID (P6). The
/// launch sweep ([`crate::journal::sweep`]) uses it to find engine
/// processes whose app is gone even when their PID never reached the
/// journal (a force-quit between the spawn and the journal write; macOS has
/// no kill-on-parent-death, D-30).
pub const OWNER_ENV: &str = "LOUDNORM_ENGINE_OWNER";

/// The FFmpeg release the app is pinned to. [`Engine::self_check`] refuses any
/// other version. A test keeps this equal to `version` in
/// `engine/engine.lock.toml`.
pub const PINNED_FFMPEG_VERSION: &str = "9.1";

/// The SHA-256 of the pinned engine binaries for one target, from
/// `engine/engine.lock.toml` (lower-case hex).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedHashes {
    /// The lock's target triple.
    pub target: &'static str,
    pub ffmpeg: &'static str,
    pub ffprobe: &'static str,
}

/// The pinned hashes of the target this crate was built for, embedded at
/// build time from `engine/engine.lock.toml`. `None` for a target the lock
/// does not cover.
///
/// The launch check compares the bundled binaries with these (see
/// [`FfmpegEngine::with_pinned_hashes`]). On macOS, signing rewrites the
/// binaries (ad-hoc now, Developer ID later, D-10), so the bundled copies
/// never match: packaging verifies the hash **before** signing, and the app
/// checks the format and a test encode at launch instead.
pub const PINNED_HASHES: Option<PinnedHashes> =
    include!(concat!(env!("OUT_DIR"), "/pinned_hashes.rs"));

/// At most this many bytes of the engine's stderr are kept for errors.
pub const STDERR_TAIL_MAX: usize = 64 * 1024;

/// What `ffprobe` reports about an input file, from its **first audio
/// stream** and its container.
#[derive(Debug, Clone, PartialEq, Default)]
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
    /// The container's tags (`format.tags`), as ffprobe names them, sorted
    /// by key. MP3, FLAC, WMA and M4A keep their tags here.
    pub format_tags: Vec<(String, String)>,
    /// The first audio stream's tags (`streams[n].tags`). Ogg (Vorbis,
    /// Opus) keeps its comments here.
    pub stream_tags: Vec<(String, String)>,
}

/// Loudness targets (EBU R128): passed to `loudnorm` in the measure pass
/// and used by [`plan_gain`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnormParams {
    /// Integrated loudness target, LUFS (`I`).
    pub i: f64,
    /// Maximum true peak, dBTP (`TP`).
    pub tp: f64,
    /// Loudness range target, LU (`LRA`). Only loudnorm sees it; a linear
    /// gain does not change the range.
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
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Measurement {
    /// Integrated loudness of the input, LUFS.
    pub input_i: f64,
    /// True peak of the input, dBTP.
    pub input_tp: f64,
    /// Loudness range of the input, LU.
    pub input_lra: f64,
    /// Gating threshold of the input, LUFS.
    pub input_thresh: f64,
    /// Offset gain `loudnorm` suggests for its own second pass, LU (unused,
    /// kept for the log).
    pub target_offset: f64,
    /// Integrated loudness of the output, LUFS. From a measure pass: what
    /// loudnorm predicts for its own processing (informational). From
    /// [`Engine::normalize`]: [`GainPlan::expected_i`], **computed** from the
    /// measurement and the gain, not re-measured.
    pub output_i: Option<f64>,
    /// True peak of the output, dBTP. From a measure pass: loudnorm's
    /// prediction. From [`Engine::normalize`]: [`GainPlan::expected_tp`],
    /// the measured input true peak plus the gain (**computed**, not
    /// re-measured; exact for linear gain before any lossy encoding).
    pub output_tp: Option<f64>,
    /// From a measure pass: what loudnorm would have done. From
    /// [`Engine::normalize`]: always [`NormalizationType::Linear`] (D-27).
    pub normalization_type: Option<NormalizationType>,
    /// Decoder errors ffmpeg reported while reading the input, although it
    /// still exited successfully (a damaged stretch mid-file: the decoder
    /// skips or conceals it). Counted from stderr lines; 0 for a clean file.
    pub decode_errors: u32,
    /// From a measure pass: `true` when there were decoder errors but all
    /// of them came **after the audio**, from data appended past its end
    /// (MP3 zero padding or a Lyrics3 tag, FLAC trailing zeros or an ID3v1
    /// tag). Both must hold: the audio decoded to the length the file
    /// declares in a header near its start ([`declared::declared_duration`]:
    /// only MP3 with a Xing/Info header, FLAC, WAV, AIFF and MP4/M4A have
    /// one; every other format is never tail-only), within 0.5 s; and a
    /// second decode, stopping 0.5 s before the end of the decoded audio,
    /// has no error. The accepted risks: damage inside the last 0.5 s of
    /// the audio passes as tail, and the pipeline cuts the output at the
    /// declared length, so a header that understates the length by less
    /// than 0.5 s loses that much real audio at the end. `false` when there
    /// were no errors or no length is declared.
    pub decode_errors_tail_only: bool,
    /// From a measure pass: how much audio was decoded, in seconds (the
    /// last position the pass reached). `None` if the engine did not say.
    /// Compared with [`declared::declared_duration`] to notice a file that
    /// is shorter than its header says, with or without decoder errors.
    pub decoded_secs: Option<f64>,
}

/// Counts the lines in an engine's stderr that report a decoder error
/// while it kept going (see [`Measurement::decode_errors`]).
///
/// `decoder_lines` also counts any line logged in a decoder's own context
/// (`[flac @ 0x...] invalid subframe padding`). Only use it for a pass that
/// runs no encoder: an encoder of the same name logs there too (FFmpeg's
/// AAC encoder prints its statistics as `[aac @ 0x...] Qavg: ...`).
pub fn count_decode_errors(stderr: &str, decoder_lines: bool) -> u32 {
    const DECODERS: [&str; 9] = [
        "aac", "alac", "flac", "mp3float", "mp3", "vorbis", "opus", "wmav1", "wmav2",
    ];
    let n = stderr
        .lines()
        .filter(|l| {
            let l = l.trim_start();
            l.contains("[dec:")
                || l.contains("Error submitting packet to decoder")
                || l.contains("Decoding error")
                || l.contains("decode_frame() failed")
                || l.contains("CRC mismatch")
                // A decoder's own context, `[flac @ 0x...] invalid subframe`.
                // (`[mp3 @` alone is also the demuxer, which only warns
                // about durations; those messages are excluded.)
                || decoder_lines && DECODERS.iter().any(|d| {
                    l.strip_prefix('[')
                        .and_then(|r| r.strip_prefix(d))
                        .is_some_and(|r| r.starts_with(" @ "))
                        && !l.contains("Estimating duration")
                })
        })
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Safety margin under the true-peak ceiling, dB (D-27).
pub const PEAK_MARGIN_DB: f64 = 0.1;

/// A peak cap this close to the wanted gain, dB, is not "limited": the
/// output misses the target by less than anything shown or measurable.
pub const LIMIT_EPSILON_DB: f64 = 1e-3;

/// The single gain the normalize pass applies, from [`plan_gain`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GainPlan {
    /// Gain to apply, dB. Negative values make the file quieter.
    pub gain_db: f64,
    /// `true` when reaching the loudness target would have pushed the true
    /// peak over the ceiling, so the gain was lowered: the output ends up
    /// quieter than the target (the UI may show "limited by peak ceiling").
    pub limited_by_peak: bool,
    /// Integrated loudness after the gain, LUFS: `input_i + gain_db`.
    pub expected_i: f64,
    /// True peak after the gain, dBTP: `input_tp + gain_db`.
    pub expected_tp: f64,
}

/// Plans the linear gain for one file (D-27).
///
/// `gain = params.i − measured.input_i`, capped at
/// `params.tp − measured.input_tp − PEAK_MARGIN_DB` so the true peak stays
/// under the ceiling. Linear gain scales loudness and true peak by the same
/// number of dB, so `expected_i` and `expected_tp` follow directly. Gains
/// can be negative (loud sources are turned down). The loudness range does
/// not matter for linear gain and is ignored.
///
/// The measurement must be finite (not silent); otherwise the result is not
/// finite and [`Engine::normalize`] refuses it.
pub fn plan_gain(measured: &Measurement, params: &LoudnormParams) -> GainPlan {
    let wanted = params.i - measured.input_i;
    let cap = params.tp - measured.input_tp - PEAK_MARGIN_DB;
    // The gain never exceeds the cap, but a shortfall below
    // LIMIT_EPSILON_DB (float noise in `wanted − cap`) is not reported as
    // "limited by the peak ceiling": the target is reached.
    let gain_db = wanted.min(cap);
    let limited_by_peak = wanted - cap > LIMIT_EPSILON_DB;
    GainPlan {
        gain_db,
        limited_by_peak,
        expected_i: measured.input_i + gain_db,
        expected_tp: measured.input_tp + gain_db,
    }
}

/// One normalize (second) pass. P3 decides the codec and container
/// arguments; the engine passes them through unchanged.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizeJob {
    /// Source file.
    pub input: PathBuf,
    /// File to write. Overwritten if it exists (`-y`).
    pub output: PathBuf,
    /// The measure pass result for `input`.
    pub measured: Measurement,
    /// The gain to apply: `plan_gain(&measured, &params)`.
    pub gain: GainPlan,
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
    /// What the launch check verified, for the log: format, hash, test
    /// encode.
    pub checks: String,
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
    /// The input is shorter than one 400 ms EBU R128 gating block, so it has
    /// no integrated loudness.
    #[error("the input is too short to measure (under 0.4 s)")]
    TooShort,
    /// The engine is not the pinned version.
    #[error("engine version {found} found, {expected} expected")]
    VersionMismatch {
        expected: &'static str,
        found: String,
    },
    /// The launch check found a damaged engine binary: not an executable of
    /// this OS, not the pinned build (hash), or a test encode that failed or
    /// hung.
    #[error("the engine at {} is damaged: {problem}", path.display())]
    Damaged { path: PathBuf, problem: String },
}

/// Outcome of [`Engine::decode`] once the child process finishes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecodeOutcome {
    /// Decoder errors FFmpeg logged on stderr while still exiting cleanly.
    pub decode_errors: u32,
    /// `true` when `decode_errors > 0` came solely from trailing data at/after
    /// EOF (such as appended tags or padding), while the audio body itself
    /// decoded cleanly with zero errors.
    pub decode_errors_tail_only: bool,
    /// Tail of stderr, at most [`STDERR_TAIL_MAX`] bytes.
    pub stderr_tail: String,
}

type WaitFuture =
    Pin<Box<dyn std::future::Future<Output = Result<DecodeOutcome, EngineError>> + Send>>;
type KillFn = Box<dyn FnOnce() + Send>;

/// Waits for a running [`Engine::decode`] process to finish, or kills and reaps it.
pub struct DecodeWaiter {
    wait_fut: WaitFuture,
    kill: Option<KillFn>,
}

impl DecodeWaiter {
    pub(crate) fn new(wait_fut: WaitFuture, kill: Option<KillFn>) -> Self {
        Self { wait_fut, kill }
    }

    /// Waits for the decode process to exit and returns its outcome.
    pub async fn wait(self) -> Result<DecodeOutcome, EngineError> {
        self.wait_fut.await
    }

    /// Kills the decode process immediately (if running) and awaits its exit so it is reaped.
    pub async fn kill_and_wait(mut self) -> Result<DecodeOutcome, EngineError> {
        if let Some(kill) = self.kill.take() {
            kill();
        }
        self.wait_fut.await
    }
}

/// Streaming handle returned by [`Engine::decode`]: yields the WAV-on-stdout
/// byte stream alongside a [`DecodeWaiter`] that reaps the child and reports
/// exit status and decoder errors.
pub struct DecodeHandle {
    stdout: Box<dyn AsyncRead + Unpin + Send>,
    waiter: DecodeWaiter,
}

impl DecodeHandle {
    pub(crate) fn new(stdout: Box<dyn AsyncRead + Unpin + Send>, waiter: DecodeWaiter) -> Self {
        Self { stdout, waiter }
    }

    /// Builds a handle from an arbitrary reader and pre-canned outcome (for fake engines in tests).
    pub fn from_reader(
        stdout: Box<dyn AsyncRead + Unpin + Send>,
        outcome: Result<DecodeOutcome, EngineError>,
    ) -> Self {
        Self {
            stdout,
            waiter: DecodeWaiter::new(Box::pin(async move { outcome }), None),
        }
    }

    /// Splits the handle into its streaming stdout reader and its child waiter.
    pub fn into_parts(self) -> (Box<dyn AsyncRead + Unpin + Send>, DecodeWaiter) {
        (self.stdout, self.waiter)
    }
}

/// The audio engine. Object-safe, so the queue can hold an
/// `Arc<dyn Engine>` and tests can substitute a fake.
#[async_trait]
pub trait Engine: Send + Sync {
    /// Reads the format of `input` (first audio stream).
    async fn probe(&self, input: &Path) -> Result<Probe, EngineError>;

    /// First pass: measures `input` with `loudnorm`. Returns
    /// [`EngineError::TooShort`] for inputs under 0.4 s and
    /// [`EngineError::Silent`] if the input is silent.
    async fn measure(
        &self,
        input: &Path,
        p: &LoudnormParams,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError>;

    /// Second pass: applies [`NormalizeJob::gain`] and writes the output.
    /// Returns the measurement with `output_i` / `output_tp` set to the
    /// plan's computed values (not re-measured) and `normalization_type`
    /// `Linear`. Sends progress 0–100, monotonic, at most about 10 times a
    /// second, and 100 after a successful exit; nothing if
    /// [`NormalizeJob::duration`] is unknown. Progress is best-effort and
    /// never blocks: values that do not fit in the channel are dropped.
    async fn normalize(
        &self,
        job: &NormalizeJob,
        progress: &mpsc::Sender<f32>,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError>;

    /// Decodes `input` to 48 kHz stereo 32-bit float WAV on stdout (`03` §4.1),
    /// streaming bytes as they arrive without buffering the whole file.
    /// Uses the same process control, cancellation, and [`SpawnObserver`]
    /// tracking as [`Engine::measure`].
    async fn decode(
        &self,
        _input: &Path,
        _cancel: &CancellationToken,
    ) -> Result<DecodeHandle, EngineError> {
        Err(EngineError::Spawn(io::Error::new(
            io::ErrorKind::Unsupported,
            "decode is not implemented for this engine",
        )))
    }

    /// Launch check: the binaries are executables of this OS (and, where
    /// configured, the pinned build), both run and are
    /// [`PINNED_FFMPEG_VERSION`], and a tiny real encode works.
    async fn self_check(&self) -> Result<EngineInfo, EngineError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAMING: LoudnormParams = LoudnormParams {
        i: -14.0,
        tp: -1.0,
        lra: 11.0,
    };

    fn m(i: f64, tp: f64, lra: f64) -> Measurement {
        Measurement {
            input_i: i,
            input_tp: tp,
            input_lra: lra,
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

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn reaches_the_target_when_the_peak_allows() {
        let g = plan_gain(&m(-20.64, -10.35, 4.0), &STREAMING);
        assert!(close(g.gain_db, 6.64));
        assert!(!g.limited_by_peak);
        assert!(close(g.expected_i, -14.0));
        assert!(close(g.expected_tp, -3.71));
    }

    #[test]
    fn caps_the_gain_at_the_peak_ceiling_minus_margin() {
        // Wanted +12.72 dB, but the peak allows only −1 − (−10.32) − 0.1.
        let g = plan_gain(
            &m(-20.72, -10.32, 0.1),
            &LoudnormParams {
                i: -8.0,
                ..STREAMING
            },
        );
        assert!(g.limited_by_peak);
        assert!(close(g.gain_db, 9.22));
        assert!(close(g.expected_tp, -1.1));
        assert!(close(g.expected_i, -11.5));
        assert!(g.expected_i < -8.0, "quieter than the target");
    }

    #[test]
    fn cap_boundary() {
        // Exactly at the cap: not limited.
        let g = plan_gain(&m(-20.0, -7.1, 5.0), &STREAMING);
        assert!(close(g.gain_db, 6.0));
        assert!(close(g.expected_tp, -1.1));
        assert!(!g.limited_by_peak);
        // A hair over: limited.
        let g = plan_gain(&m(-20.0, -7.09, 5.0), &STREAMING);
        assert!(g.limited_by_peak);
        assert!(close(g.gain_db, 5.99));
    }

    #[test]
    fn float_noise_at_the_cap_is_not_limited() {
        // −14 − (−20.1) = 6.1 and −1 − (−7.2) − 0.1 = 6.1, but in floating
        // point the cap comes out a hair under the wanted gain.
        let m = m(-20.1, -7.2, 5.0);
        let wanted = STREAMING.i - m.input_i;
        let cap = STREAMING.tp - m.input_tp - PEAK_MARGIN_DB;
        assert!(wanted > cap, "the float noise this test is about");
        let g = plan_gain(&m, &STREAMING);
        assert!(!g.limited_by_peak);
        assert!(g.gain_db <= cap, "never over the cap");
        assert!(close(g.expected_i, -14.0));
        // A real shortfall is still reported.
        let g = plan_gain(&self::m(-20.1, -7.0, 5.0), &STREAMING);
        assert!(g.limited_by_peak);
    }

    /// The property behind the epsilon: over many plans, "limited" is only
    /// reported when the output really ends up quieter than the target.
    #[test]
    fn limited_only_with_a_real_shortfall() {
        let mut flagged = 0;
        for i in 0..2000 {
            for t in 0..50 {
                let input_i = -40.0 + f64::from(i) * 0.0137;
                let input_tp = input_i + 0.5 + f64::from(t) * 0.311;
                let g = plan_gain(&m(input_i, input_tp, 5.0), &STREAMING);
                assert!(g.expected_tp <= STREAMING.tp - PEAK_MARGIN_DB + 1e-9);
                if g.limited_by_peak {
                    flagged += 1;
                    assert!(g.expected_i < STREAMING.i - LIMIT_EPSILON_DB / 2.0);
                } else {
                    assert!((g.expected_i - STREAMING.i).abs() <= LIMIT_EPSILON_DB);
                }
            }
        }
        assert!(flagged > 0);
    }

    #[test]
    fn turns_loud_sources_down() {
        let g = plan_gain(&m(-6.0, 0.5, 6.0), &STREAMING);
        assert!(close(g.gain_db, -8.0));
        assert!(!g.limited_by_peak);
        assert!(close(g.expected_tp, -7.5));
        // Even a source already over the ceiling at the target loudness is
        // turned down far enough.
        let g = plan_gain(&m(-14.0, 2.0, 6.0), &STREAMING);
        assert!(g.limited_by_peak);
        assert!(close(g.gain_db, -3.1));
        assert!(close(g.expected_tp, -1.1));
    }

    #[test]
    fn loudness_range_is_ignored() {
        // LRA 0 (a steady tone) is where loudnorm's own pass 2 goes dynamic;
        // a linear gain does not care.
        let a = plan_gain(&m(-23.0, -23.0, 0.0), &STREAMING);
        let b = plan_gain(
            &m(-23.0, -23.0, 20.0),
            &LoudnormParams {
                lra: 1.0,
                ..STREAMING
            },
        );
        assert_eq!(a, b);
        assert!(close(a.gain_db, 9.0));
    }

    #[test]
    fn already_at_target_is_zero_gain() {
        let g = plan_gain(&m(-14.0, -5.0, 3.0), &STREAMING);
        assert!(close(g.gain_db, 0.0));
        assert!(!g.limited_by_peak);
    }

    #[test]
    fn decode_errors_are_counted_from_stderr() {
        let damaged = "\
[mp3float @ 0x7f92] Header missing
[aist#0:0/mp3 @ 0x7f92] [dec:mp3float @ 0x7f9] Error submitting packet to decoder: Invalid data
[flac @ 0x7f1d] decode_frame() failed
[aac @ 0x7fd9] channel element 2.0 is not allocated
[in#0/ogg @ 0x7fba] CRC mismatch!
";
        assert_eq!(count_decode_errors(damaged, true), 5);
        assert_eq!(count_decode_errors(damaged, false), 3);
        let clean = "\
[mp3 @ 0x1] Estimating duration from bitrate, this may be inaccurate
[aist#0:0/pcm_s16le @ 0x2] Guessed Channel Layout: stereo
[Parsed_loudnorm_0 @ 0x3]
{ \"input_i\" : \"-20.0\" }
[out#0/null @ 0x4] video:0KiB audio:14812KiB
";
        assert_eq!(count_decode_errors(clean, true), 0);
        let aac_encoder = "[aac @ 0x7f95] Qavg: 0.519  Tr: 0.4%\n";
        assert_eq!(count_decode_errors(aac_encoder, false), 0);
    }

    #[test]
    fn silence_gives_a_non_finite_plan() {
        let g = plan_gain(&m(f64::NEG_INFINITY, f64::NEG_INFINITY, 0.0), &STREAMING);
        assert!(!g.gain_db.is_finite());
    }
}
