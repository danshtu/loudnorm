//! A fake [`Engine`] for injecting failures into the pipeline (test-only).
//!
//! Each call is answered by a closure, so a test decides exactly what the
//! "engine" does. Calls are counted and recorded.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use loudnorm_core::engine::{
    Engine, EngineError, EngineInfo, LoudnormParams, Measurement, NormalizationType, NormalizeJob,
    Probe,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

type MeasureFn = dyn Fn(&Path, usize) -> Result<Measurement, EngineError> + Send + Sync;
type NormalizeFn = dyn Fn(&NormalizeJob, usize) -> Result<(), EngineError> + Send + Sync;
type ProbeFn = dyn Fn(&Path) -> Result<Probe, EngineError> + Send + Sync;

pub struct FakeEngine {
    pub probe: Box<ProbeFn>,
    /// Called with the path and the 0-based index of this measure call.
    pub measure: Box<MeasureFn>,
    /// Called with the job and the 0-based index of this normalize call.
    /// The fake writes a few bytes to the output first, like ffmpeg would.
    pub normalize: Box<NormalizeFn>,
    pub measures: AtomicUsize,
    pub normalizes: AtomicUsize,
    /// The gain of every normalize call, in order.
    pub gains: Mutex<Vec<f64>>,
    /// The output of every normalize call, in order.
    pub outputs: Mutex<Vec<PathBuf>>,
    /// Normalize writes its output, then never finishes (until dropped).
    pub hang: bool,
}

/// A plausible measurement.
pub fn measurement(i: f64, tp: f64) -> Measurement {
    Measurement {
        input_i: i,
        input_tp: tp,
        input_lra: 5.0,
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

/// A one-minute stereo 128 kbit/s MP3, as ffprobe would describe it.
pub fn mp3_probe() -> Probe {
    Probe {
        has_audio: true,
        codec: "mp3".into(),
        sample_rate: 44_100,
        channels: 2,
        sample_fmt: Some("fltp".into()),
        bits_per_sample: None,
        bit_rate: Some(128_000),
        duration: Some(60.0),
        format_name: "mp3".into(),
        ..Probe::default()
    }
}

/// A one-minute 16-bit stereo WAV.
pub fn wav_probe() -> Probe {
    Probe {
        has_audio: true,
        codec: "pcm_s16le".into(),
        sample_rate: 44_100,
        channels: 2,
        sample_fmt: Some("s16".into()),
        bits_per_sample: Some(16),
        bit_rate: Some(1_411_200),
        duration: Some(60.0),
        format_name: "wav".into(),
        ..Probe::default()
    }
}

impl FakeEngine {
    /// Probes as `probe`, measures −20 LUFS / −10 dBTP, normalizes fine.
    pub fn ok(probe: Probe) -> Self {
        Self {
            probe: Box::new(move |_| Ok(probe.clone())),
            measure: Box::new(|_, _| Ok(measurement(-20.0, -10.0))),
            normalize: Box::new(|_, _| Ok(())),
            measures: AtomicUsize::new(0),
            normalizes: AtomicUsize::new(0),
            gains: Mutex::new(Vec::new()),
            outputs: Mutex::new(Vec::new()),
            hang: false,
        }
    }

    pub fn hanging(mut self) -> Self {
        self.hang = true;
        self
    }

    pub fn with_measure(
        mut self,
        f: impl Fn(&Path, usize) -> Result<Measurement, EngineError> + Send + Sync + 'static,
    ) -> Self {
        self.measure = Box::new(f);
        self
    }

    pub fn with_normalize(
        mut self,
        f: impl Fn(&NormalizeJob, usize) -> Result<(), EngineError> + Send + Sync + 'static,
    ) -> Self {
        self.normalize = Box::new(f);
        self
    }

    pub fn with_probe(
        mut self,
        f: impl Fn(&Path) -> Result<Probe, EngineError> + Send + Sync + 'static,
    ) -> Self {
        self.probe = Box::new(f);
        self
    }
}

#[async_trait]
impl Engine for FakeEngine {
    async fn probe(&self, input: &Path) -> Result<Probe, EngineError> {
        (self.probe)(input)
    }

    async fn measure(
        &self,
        input: &Path,
        _p: &LoudnormParams,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError> {
        if cancel.is_cancelled() {
            return Err(EngineError::Cancelled);
        }
        let n = self.measures.fetch_add(1, Ordering::SeqCst);
        (self.measure)(input, n)
    }

    async fn normalize(
        &self,
        job: &NormalizeJob,
        progress: &mpsc::Sender<f32>,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError> {
        if cancel.is_cancelled() {
            return Err(EngineError::Cancelled);
        }
        let n = self.normalizes.fetch_add(1, Ordering::SeqCst);
        self.gains.lock().unwrap().push(job.gain.gain_db);
        self.outputs.lock().unwrap().push(job.output.clone());
        std::fs::write(&job.output, b"fake audio").unwrap();
        (self.normalize)(job, n)?;
        if self.hang {
            let _ = progress.try_send(1.0);
            std::future::pending::<()>().await;
        }
        let _ = progress.try_send(100.0);
        Ok(Measurement {
            output_i: Some(job.gain.expected_i),
            output_tp: Some(job.gain.expected_tp),
            normalization_type: Some(NormalizationType::Linear),
            ..job.measured
        })
    }

    async fn self_check(&self) -> Result<EngineInfo, EngineError> {
        Ok(EngineInfo {
            ffmpeg_version: "9.1".into(),
            ffprobe_version: "9.1".into(),
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            checks: "fake".into(),
        })
    }
}
