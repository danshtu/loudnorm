//! The per-file pipeline (handoff §3 step 4, phase 3).
//!
//! [`run`] takes one dropped file and the settings snapshot taken when it was
//! dropped (decision 9) and produces exactly one [`FileOutcome`]: a normalized
//! output, one plain-language [`Failure`], a skip, a cancel, or "the engine
//! is broken" for the app to escalate.
//!
//! # Steps
//!
//! 1. **Check** (decision 7), before any expensive work: the input exists and
//!    opens; the output folder accepts a probe file; the engine can read the
//!    format (probe) and the input has an audio stream; there is room for the
//!    estimated output plus 10 % plus 10 MB.
//! 2. **Measure** with loudnorm, then [`plan_gain`] (D-27, D-28).
//! 3. **Normalize** into a hidden temp file in the destination folder,
//!    `.<stem>.loudnorm-<jobid>.partial.<ext>`, listed in the crash journal
//!    (D-07).
//! 4. **Verify** risky lossy outputs (D-32, D-34): when the planned true peak
//!    is within 1 dB of the ceiling, measure the encoded temp file; if it is
//!    more than 0.3 LU off the plan or over the ceiling, correct the gain
//!    once into a second temp file, measure that too, and keep the better
//!    of the two. Verified "after" values are measured; lossless ones are
//!    computed (exact for a linear gain); other lossy ones are computed and
//!    flagged as estimates.
//! 5. **Finalize**: rename the temp file into place (atomically replacing the
//!    original in overwrite-original mode), re-checking the name conflict in
//!    case another program created the file meanwhile.
//!
//! The temp file is deleted on every other way out: failure, cancel, a
//! dropped future or a panic.

mod encoding;
mod naming;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use encoding::{
    EncodePlan, estimate_bytes, is_gain_tag, plan as plan_encoding, strip_gain_tags,
};

use crate::engine::{
    Engine, EngineError, GainPlan, LoudnormParams, Measurement, NormalizeJob, PEAK_MARGIN_DB,
    Probe, plan_gain,
};
use crate::errors::{self, Failure, FailureKind, Mapped, Step};
use crate::journal::Journal;
use crate::settings::{Conflict, Naming, SaveLocation, Settings};
use naming::{NameSpec, NoPick, Reservations, TempOutput};

/// Extensions accepted at drop time (D-05), lower case.
pub const SUPPORTED_EXTENSIONS: [&str; 13] = [
    "wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "m4a", "aac", "ogg", "oga", "opus", "wma",
];

/// The drop-time check (D-05): an existing regular file (symlinks
/// followed; not a folder, FIFO, socket or device), with a supported
/// extension (any case). Content is checked by [`run`].
pub fn is_supported_input(path: &Path) -> bool {
    let ext_ok = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
    ext_ok && fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// Identifies one job. Also part of the temp file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub u64);

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One file to normalize, with the settings in effect when it was dropped.
#[derive(Debug, Clone)]
pub struct FileJob {
    pub id: JobId,
    pub input: PathBuf,
    /// The snapshot taken at drop time (decision 9). Later settings changes
    /// do not reach this job.
    pub settings: Arc<Settings>,
}

/// Progress of one file, in order: `Checking`, `Measuring`, then
/// `Normalizing` percentages, then `Verifying` for lossy outputs. A lossy
/// correction (D-32) repeats `Normalizing` from 0 and `Verifying`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FileEvent {
    Checking,
    Measuring,
    /// 0–100.
    Normalizing(f32),
    /// Measuring the encoded lossy output (D-32).
    Verifying,
}

/// How one file ended.
#[derive(Debug, Clone, PartialEq)]
pub enum FileOutcome {
    Done {
        /// Integrated loudness of the input, LUFS.
        before_lufs: f64,
        /// Integrated loudness of the output, LUFS: measured for verified
        /// lossy outputs, computed from the linear gain otherwise.
        after_lufs: f64,
        /// True peak of the output, dBTP (measured or computed, as above).
        after_tp: f64,
        /// The gain was lowered to keep the true peak under the ceiling, so
        /// the output is quieter than the target (D-27).
        limited_by_peak: bool,
        /// `true` for lossy outputs that were not verified (D-34): the
        /// "after" values are computed, and lossy encoding can move them a
        /// little. `false` for lossless outputs (exact) and verified lossy
        /// ones (measured). The UI shows estimates as such.
        after_is_estimate: bool,
        output: PathBuf,
        /// Things worth logging that did not stop the job, for example
        /// damaged stretches the decoder skipped.
        warnings: Vec<String>,
    },
    Failed(Failure),
    Cancelled,
    /// The conflict policy is "skip" and the output name exists.
    Skipped {
        reason: String,
    },
    /// The engine is missing, not runnable or the wrong version (§4.4): an
    /// app-level error, not a row failure.
    EngineBroken(String),
}

/// Inputs looked up for protection ([`PipelineCtx::prepare_protection`]).
#[derive(Debug, Clone, Default)]
pub struct PreparedInputs(Vec<OsString>);

/// Returns the free space, in bytes, of the volume holding a directory.
pub type FreeSpaceFn = dyn Fn(&Path) -> io::Result<u64> + Send + Sync;

/// State shared by all jobs: output-name reservations and the crash journal.
pub struct PipelineCtx {
    reservations: Arc<Reservations>,
    journal: Option<Arc<Journal>>,
    free_space: Arc<FreeSpaceFn>,
    verify_lossy: bool,
}

impl fmt::Debug for PipelineCtx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipelineCtx")
            .field("journal", &self.journal)
            .field("verify_lossy", &self.verify_lossy)
            .finish_non_exhaustive()
    }
}

impl PipelineCtx {
    /// A context recording temp files in `journal`. Give the same journal to
    /// the engine with [`crate::engine::FfmpegEngine::with_spawn_observer`]
    /// so it records engine PIDs too.
    pub fn new(journal: Arc<Journal>) -> Self {
        Self {
            journal: Some(journal),
            ..Self::without_journal()
        }
    }

    /// A context with no crash journal (tests, benchmarks).
    pub fn without_journal() -> Self {
        Self {
            reservations: Arc::default(),
            journal: None,
            free_space: Arc::new(|dir: &Path| fs4::available_space(dir)),
            verify_lossy: true,
        }
    }

    /// Replaces the free-space query (tests inject small values).
    #[must_use]
    pub fn with_free_space(mut self, f: Arc<FreeSpaceFn>) -> Self {
        self.free_space = f;
        self
    }

    /// Turns lossy verify-and-correct (D-32) off or on. On by default; off
    /// only for benchmarks measuring its cost.
    #[must_use]
    pub fn with_lossy_verify(mut self, on: bool) -> Self {
        self.verify_lossy = on;
        self
    }

    pub fn journal(&self) -> Option<&Arc<Journal>> {
        self.journal.as_ref()
    }

    /// Registers inputs that no output may overwrite (P4 registers every
    /// queued input of the batch). Each job also protects its own input.
    pub fn protect_inputs<P: AsRef<Path>>(&self, inputs: impl IntoIterator<Item = P>) {
        for p in inputs {
            self.reservations.protect(p.as_ref());
        }
    }

    /// [`PipelineCtx::protect_inputs`] in two steps: this one looks the
    /// inputs up on disk (resolving symlinks, which can be slow on a network
    /// mount) and touches no shared state; [`PipelineCtx::protect_prepared`]
    /// then registers them at once. The queue calls this before taking its
    /// own lock.
    pub fn prepare_protection<P: AsRef<Path>>(
        &self,
        inputs: impl IntoIterator<Item = P>,
    ) -> PreparedInputs {
        PreparedInputs(
            inputs
                .into_iter()
                .map(|p| naming::key(p.as_ref()))
                .collect(),
        )
    }

    /// Registers inputs looked up by [`PipelineCtx::prepare_protection`].
    pub fn protect_prepared(&self, prepared: PreparedInputs) {
        self.reservations.protect_keys(prepared.0);
    }

    /// Ends a batch: forgets the protected inputs and the output names of
    /// finished jobs, which are otherwise kept so later jobs of the batch
    /// get `(2)` instead of overwriting them.
    pub fn release_batch(&self) {
        self.reservations.release_batch();
    }
}

/// A lossy output more than this far from the plan is corrected (D-32), LU.
pub const VERIFY_TOLERANCE_LU: f64 = 0.3;

/// D-34: a lossy output is verified only if its planned true peak is within
/// this many dB of the ceiling (every peak-limited plan is).
pub const VERIFY_WINDOW_DB: f64 = 1.0;

/// `true` if a lossy output with this plan is verified (D-34).
pub fn is_risky(plan: &GainPlan, params: &LoudnormParams) -> bool {
    plan.limited_by_peak || plan.expected_tp > params.tp - VERIFY_WINDOW_DB
}

/// A file that decodes more than this much shorter than its header says is
/// damaged, s.
pub const SHORT_DECODE_TOLERANCE_SECS: f64 = 0.5;

/// Extra free space required beyond the estimate: 10 % plus 10 MB.
fn space_needed(estimate: u64) -> u64 {
    estimate
        .saturating_add(estimate / 10)
        .saturating_add(10 * 1000 * 1000)
}

/// Why a step stopped the job early.
enum Stop {
    Outcome(FileOutcome),
}

impl From<Failure> for Stop {
    fn from(f: Failure) -> Self {
        Stop::Outcome(FileOutcome::Failed(f))
    }
}

impl From<Mapped> for Stop {
    fn from(m: Mapped) -> Self {
        Stop::Outcome(match m {
            Mapped::Failed(f) => FileOutcome::Failed(f),
            Mapped::Cancelled => FileOutcome::Cancelled,
            Mapped::EngineBroken(d) => FileOutcome::EngineBroken(d),
        })
    }
}

/// Runs one file through the pipeline. See the module docs.
///
/// Cancel with `cancel`; the engine child is dead and the temp file deleted
/// when [`FileOutcome::Cancelled`] is returned. Dropping the future also
/// cleans up.
pub async fn run(
    job: FileJob,
    engine: Arc<dyn Engine>,
    ctx: &PipelineCtx,
    cancel: CancellationToken,
    mut events: impl FnMut(FileEvent),
) -> FileOutcome {
    match run_inner(&job, &*engine, ctx, &cancel, &mut events).await {
        Ok(outcome) | Err(Stop::Outcome(outcome)) => outcome,
    }
}

fn engine_err(step: Step, input: &Path, e: EngineError) -> Stop {
    errors::from_engine(step, input, e).into()
}

fn cancelled(cancel: &CancellationToken) -> Result<(), Stop> {
    if cancel.is_cancelled() {
        Err(Stop::Outcome(FileOutcome::Cancelled))
    } else {
        Ok(())
    }
}

/// Preflight of the input itself: it exists and opens for reading. Returns
/// its metadata, to notice later changes.
fn check_input(input: &Path) -> Result<fs::Metadata, Failure> {
    let meta = fs::metadata(input).map_err(|e| {
        let kind = if e.kind() == io::ErrorKind::NotFound {
            FailureKind::Missing
        } else {
            FailureKind::Unreadable
        };
        Failure::new(kind, format!("{}: {e}", input.display()))
    })?;
    if meta.is_dir() {
        return Err(Failure::new(
            FailureKind::Unreadable,
            format!("{} is a folder", input.display()),
        ));
    }
    // Checked before opening: opening a FIFO blocks until someone writes
    // to it, which would hang the worker.
    if !meta.is_file() {
        return Err(Failure::new(
            FailureKind::Unreadable,
            format!("{} is not a regular file", input.display()),
        ));
    }
    fs::File::open(input).map_err(|e| {
        let kind = if e.kind() == io::ErrorKind::NotFound {
            FailureKind::Missing
        } else {
            FailureKind::Unreadable
        };
        Failure::new(kind, format!("opening {}: {e}", input.display()))
    })?;
    if meta.len() == 0 {
        return Err(Failure::new(
            FailureKind::Unreadable,
            format!("{} is empty (0 bytes)", input.display()),
        ));
    }
    Ok(meta)
}

/// `true` if `input` still has the length and modification time it had at
/// preflight.
fn unchanged_since(input: &Path, before: &fs::Metadata) -> bool {
    fs::metadata(input)
        .is_ok_and(|now| now.len() == before.len() && now.modified().ok() == before.modified().ok())
}

/// Preflight of the output folder: it is a folder and accepts a new file.
fn check_output_dir(dir: &Path, id: JobId) -> Result<(), Failure> {
    match fs::metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(Failure::new(
                FailureKind::OutputNotWritable,
                format!("{} is not a folder", dir.display()),
            ));
        }
        Err(e) => return Err(errors::from_output_io("output folder", dir, &e)),
    }
    write_check(dir, write_check_names(dir, id))
}

/// Fresh, unpredictable names for the write check.
fn write_check_names(dir: &Path, id: JobId) -> impl Iterator<Item = PathBuf> + '_ {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    (0..16).map(move |_| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        dir.join(format!(
            ".loudnorm-write-check-{}-{id}-{n}-{nanos:09}.tmp",
            std::process::id()
        ))
    })
}

/// Creates (exclusively) and deletes the first of `names` that does not
/// exist. Never deletes a file it did not create.
fn write_check(dir: &Path, names: impl Iterator<Item = PathBuf>) -> Result<(), Failure> {
    for probe in names {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(f) => {
                drop(f);
                let _ = fs::remove_file(&probe);
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(errors::from_output_io("writing a test file in", dir, &e)),
        }
    }
    Err(Failure::new(
        FailureKind::Other,
        format!(
            "could not find a free name for a test file in {}",
            dir.display()
        ),
    ))
}

/// Where the output goes and what it is called, from sanitized settings.
fn name_spec(input: &Path, settings: &Settings, ext: &str) -> NameSpec {
    let input_dir = match input.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_owned(),
        _ => PathBuf::from("."),
    };
    let stem = input.file_stem().unwrap_or_default().to_owned();
    match &settings.naming {
        Naming::OverwriteOriginal => {
            let same_ext = input.extension().is_some_and(|e| e == OsStr::new(ext));
            NameSpec {
                dir: input_dir,
                base: stem,
                ext: ext.to_owned(),
                // A changed format (forced lossless) cannot replace the
                // original in place: it becomes a new file next to it,
                // under the conflict policy, and the original is kept.
                conflict: settings.on_conflict,
                is_original: same_ext,
            }
        }
        Naming::Suffix(suffix) => {
            let dir = match &settings.save_location {
                SaveLocation::NextToOriginal => input_dir,
                SaveLocation::Folder(f) => f.clone(),
            };
            let mut base: OsString = stem;
            base.push(suffix);
            NameSpec {
                dir,
                base,
                ext: ext.to_owned(),
                conflict: settings.on_conflict,
                is_original: false,
            }
        }
    }
}

async fn run_inner(
    job: &FileJob,
    engine: &dyn Engine,
    ctx: &PipelineCtx,
    cancel: &CancellationToken,
    events: &mut impl FnMut(FileEvent),
) -> Result<FileOutcome, Stop> {
    events(FileEvent::Checking);
    cancelled(cancel)?;
    let input = job.input.as_path();
    // Never trust raw values (D-16): the snapshot may come from anywhere.
    let (settings, _) = (*job.settings).clone().sanitized();
    let params = LoudnormParams {
        i: settings.target.lufs(),
        tp: settings.true_peak_dbtp,
        lra: settings.loudness_range,
    };

    let input_meta = check_input(input)?;
    let input_len = input_meta.len();
    ctx.reservations.protect(input);
    let input_ext = input
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();

    // The output folder can be checked before the probe: it does not depend
    // on the format.
    let provisional = name_spec(input, &settings, &input_ext);
    check_output_dir(&provisional.dir, job.id)?;

    let probe = engine
        .probe(input)
        .await
        .map_err(|e| engine_err(Step::Probe, input, e))?;
    cancelled(cancel)?;
    if !probe.has_audio {
        return Err(Failure::new(
            FailureKind::Unreadable,
            format!("{} has no audio stream", input.display()),
        )
        .into());
    }

    let enc = encoding::plan(&probe, settings.output_format, &input_ext);
    let spec = name_spec(input, &settings, &enc.ext);
    check_space(ctx, &spec.dir, &probe, &enc, input_len)?;

    let picked = match naming::pick(&ctx.reservations, &spec, 1) {
        Ok(p) => p,
        Err(NoPick::Skip(path)) => {
            return Ok(FileOutcome::Skipped {
                reason: format!("{} already exists", path.display()),
            });
        }
        Err(NoPick::TooMany) => {
            return Err(Failure::new(
                FailureKind::Other,
                format!("too many numbered copies of {}", spec.path(1).display()),
            )
            .into());
        }
        Err(NoPick::Folder(path)) => {
            return Err(Failure::new(
                FailureKind::OutputNotWritable,
                format!(
                    "a folder named {} is where the output should go",
                    path.display()
                ),
            )
            .into());
        }
    };

    events(FileEvent::Measuring);
    let measured = engine
        .measure(input, &params, cancel)
        .await
        .map_err(|e| engine_err(Step::Measure, input, e))?;
    cancelled(cancel)?;
    let plan = plan_gain(&measured, &params);

    let temp_stem = picked.path.file_stem().unwrap_or_default().to_owned();
    let mut temp = TempOutput::create(
        &spec.dir,
        &temp_stem,
        job.id.0,
        &enc.ext,
        ctx.journal.clone(),
    )
    .map_err(|e| errors::from_output_io("creating a temp file in", &spec.dir, &e))?;

    // A file that decodes shorter than its own header says (cut short, even
    // on a sample boundary with no decoder error) is damaged: never the
    // source of a replaced original; a warning otherwise (P6 review).
    let declared_len = crate::engine::declared::declared_duration(input, &probe);
    let mut warnings = Vec::new();
    if let (Some(declared), Some(decoded)) = (declared_len, measured.decoded_secs)
        && decoded < declared - SHORT_DECODE_TOLERANCE_SECS
    {
        let what = format!(
            "{} has only {decoded:.2} s of audio that could be read, but its header says \
             {declared:.2} s",
            input.display()
        );
        if spec.is_original {
            return Err(Failure::new(
                FailureKind::Unreadable,
                format!("{what}; the original was left unchanged"),
            )
            .into());
        }
        warnings.push(format!(
            "{what}; the copy has only the audio that could be read"
        ));
    }

    // Decoder errors only from data after the audio (padding, a tag; see
    // `Measurement::decode_errors_tail_only`): the output stops at the
    // length the file declares, so nothing decoded from that junk (a few
    // frames of noise from random bytes) reaches it.
    let tail_only = measured.decode_errors > 0 && measured.decode_errors_tail_only;
    let declared = if tail_only { declared_len } else { None };
    let mut container_args = enc.container_args.clone();
    if let Some(secs) = declared {
        container_args.push("-t".into());
        container_args.push(format!("{secs:.6}").into());
    }
    let mut nj = NormalizeJob {
        input: input.to_owned(),
        output: temp.path().to_owned(),
        measured,
        gain: plan,
        duration: declared.or(probe.duration),
        codec_args: enc.codec_args.clone(),
        container_args,
    };
    let encoded = normalize(engine, &nj, cancel, events).await?;
    let mut decode_errors = measured.decode_errors.max(encoded.decode_errors);

    let verify = enc.lossy && ctx.verify_lossy && (enc.always_verify || is_risky(&plan, &params));
    let (after_i, after_tp, limited) = if verify {
        let second_temp = || {
            TempOutput::create(
                &spec.dir,
                &temp_stem,
                job.id.0,
                &enc.ext,
                ctx.journal.clone(),
            )
            .map_err(|e| errors::from_output_io("creating a temp file in", &spec.dir, &e))
        };
        let v = verify_and_correct(
            engine,
            &mut nj,
            &mut temp,
            second_temp,
            &params,
            cancel,
            events,
        )
        .await?;
        decode_errors = decode_errors.max(v.decode_errors);
        (v.i, v.tp, v.limited)
    } else {
        (plan.expected_i, plan.expected_tp, plan.limited_by_peak)
    };
    cancelled(cancel)?;

    // Errors only from data after the end of the audio (padding, a tag):
    // the audio decoded to its declared length, with no error before its
    // last half second (P6). Anything else counts as damage.
    if decode_errors > 0 && tail_only && declared.is_some() {
        warnings.push(format!(
            "{} has {decode_errors} unreadable stretch(es) after the end of its audio \
             (trailing data such as padding or a tag), which were left out: the copy stops \
             at the length in the file's header, and the audio decoded to that length with \
             no error before its last half second. Damage within that last half second \
             would not have been noticed, and if the header understates the length by less \
             than half a second, that much audio at the very end was cut",
            input.display()
        ));
    } else if decode_errors > 0 {
        let what = format!(
            "{} has {decode_errors} damaged stretch(es) that the decoder skipped",
            input.display()
        );
        if spec.is_original {
            // Never replace the user's only copy with a result made from a
            // damaged read.
            return Err(Failure::new(
                FailureKind::Unreadable,
                format!("{what}; the original was left unchanged"),
            )
            .into());
        }
        warnings.push(what);
    }
    if spec.is_original {
        if !unchanged_since(input, &input_meta) {
            return Err(Failure::new(
                FailureKind::Other,
                format!(
                    "{}: the file changed while it was being processed, so it was not replaced",
                    input.display()
                ),
            )
            .into());
        }
        copy_permissions(input, temp.path());
    }
    let output = finalize(ctx, &spec, picked, &mut temp)?;
    Ok(match output {
        Some(output) => FileOutcome::Done {
            before_lufs: measured.input_i,
            after_lufs: after_i,
            after_tp,
            limited_by_peak: limited,
            after_is_estimate: enc.lossy && !verify,
            output,
            warnings,
        },
        None => FileOutcome::Skipped {
            reason: format!(
                "{} was created by another program while this file was processed",
                spec.path(1).display()
            ),
        },
    })
}

fn check_space(
    ctx: &PipelineCtx,
    dir: &Path,
    probe: &Probe,
    enc: &EncodePlan,
    input_len: u64,
) -> Result<(), Failure> {
    let mut estimate = estimate_bytes(probe, enc, input_len);
    if enc.lossy && ctx.verify_lossy {
        // Not yet known whether it will be verified (D-34): assume so.
        // A correction (D-32) briefly needs a second copy.
        estimate = estimate.saturating_mul(2);
    }
    let needed = space_needed(estimate);
    // If the free space cannot be read, go ahead: a real shortage still
    // shows up as a write error.
    if let Ok(free) = (ctx.free_space)(dir)
        && free < needed
    {
        return Err(Failure::new(
            FailureKind::DiskFull,
            format!(
                "{} has {} MB free; this file needs about {} MB",
                dir.display(),
                free / 1_000_000,
                needed.div_ceil(1_000_000)
            ),
        ));
    }
    Ok(())
}

/// Runs a normalize pass, forwarding progress as [`FileEvent::Normalizing`].
async fn normalize(
    engine: &dyn Engine,
    nj: &NormalizeJob,
    cancel: &CancellationToken,
    events: &mut impl FnMut(FileEvent),
) -> Result<Measurement, Stop> {
    events(FileEvent::Normalizing(0.0));
    let (tx, mut rx) = mpsc::channel(32);
    let work = engine.normalize(nj, &tx, cancel);
    tokio::pin!(work);
    let result = loop {
        tokio::select! {
            r = &mut work => break r,
            Some(p) = rx.recv() => events(FileEvent::Normalizing(p)),
        }
    };
    while let Ok(p) = rx.try_recv() {
        events(FileEvent::Normalizing(p));
    }
    result.map_err(|e| engine_err(Step::Normalize, &nj.input, e))
}

/// `true` if a measured lossy output needs the one correction (D-32).
fn needs_correction(m: &Measurement, plan: &GainPlan, params: &LoudnormParams) -> bool {
    (m.input_i - plan.expected_i).abs() > VERIFY_TOLERANCE_LU || m.input_tp > params.tp
}

/// The corrected gain plan: shift by the measured loudness error, capped so
/// the measured peak plus the shift stays `PEAK_MARGIN_DB` under the ceiling.
fn corrected_plan(m: &Measurement, plan: &GainPlan, params: &LoudnormParams) -> GainPlan {
    let wanted = plan.expected_i - m.input_i;
    let cap = params.tp - PEAK_MARGIN_DB - m.input_tp;
    let capped = wanted > cap;
    let delta = if capped { cap } else { wanted };
    GainPlan {
        gain_db: plan.gain_db + delta,
        limited_by_peak: plan.limited_by_peak || capped,
        expected_i: m.input_i + delta,
        expected_tp: m.input_tp + delta,
    }
}

/// How far a measured lossy output is from what we want, for picking the
/// better of two encodes: any true peak over the ceiling is worse than any
/// loudness error; among those under it, the smaller loudness error wins.
fn miss(m: &Measurement, target_i: f64, params: &LoudnormParams) -> (bool, f64) {
    if m.input_tp > params.tp {
        (true, m.input_tp)
    } else {
        (false, (m.input_i - target_i).abs())
    }
}

/// What verifying found about the kept encode.
struct Verified {
    i: f64,
    tp: f64,
    limited: bool,
    /// Decoder errors in the input while re-encoding for a correction.
    decode_errors: u32,
}

/// D-32: measure the encoded output and correct at most once. Returns the
/// measured loudness and true peak of the kept file, and whether the peak
/// limited its gain.
///
/// The correction is encoded to a second temp file and measured too, and the
/// better of the two encodes is kept (by [`miss`]). A lossy codec moves the
/// true peak differently on every encode, so a correction can land further
/// off than the encode it corrects; keeping the better one means correcting
/// never makes a file worse.
async fn verify_and_correct(
    engine: &dyn Engine,
    nj: &mut NormalizeJob,
    temp: &mut TempOutput,
    second_temp: impl FnOnce() -> Result<TempOutput, Failure>,
    params: &LoudnormParams,
    cancel: &CancellationToken,
    events: &mut impl FnMut(FileEvent),
) -> Result<Verified, Stop> {
    let input = nj.input.clone();
    events(FileEvent::Verifying);
    let first = engine
        .measure(temp.path(), params, cancel)
        .await
        .map_err(|e| engine_err(Step::Verify, &input, e))?;
    let plan = nj.gain;
    let keep_first = Verified {
        i: first.input_i,
        tp: first.input_tp,
        limited: plan.limited_by_peak,
        decode_errors: 0,
    };
    if !needs_correction(&first, &plan, params) {
        return Ok(keep_first);
    }
    cancelled(cancel)?;
    let corrected = corrected_plan(&first, &plan, params);
    let second_file = second_temp()?;
    let mut cj = nj.clone();
    cj.gain = corrected;
    cj.output = second_file.path().to_owned();
    let reencoded = normalize(engine, &cj, cancel, events).await?;
    events(FileEvent::Verifying);
    let second = engine
        .measure(second_file.path(), params, cancel)
        .await
        .map_err(|e| engine_err(Step::Verify, &input, e))?;
    let target = plan.expected_i;
    if miss(&second, target, params) < miss(&first, target, params) {
        // Keep the correction; the first encode is deleted on drop.
        *temp = second_file;
        *nj = cj;
        Ok(Verified {
            i: second.input_i,
            tp: second.input_tp,
            limited: corrected.limited_by_peak,
            decode_errors: reencoded.decode_errors,
        })
    } else {
        Ok(Verified {
            decode_errors: reencoded.decode_errors,
            ..keep_first
        })
    }
}

/// Gives the replacement the original's permissions (best effort, Unix).
fn copy_permissions(from: &Path, to: &Path) {
    #[cfg(unix)]
    if let Ok(meta) = fs::metadata(from) {
        let _ = fs::set_permissions(to, meta.permissions());
    }
    #[cfg(not(unix))]
    let _ = (from, to);
}

/// Renames the temp file into place. `Ok(None)` means "skipped": the skip
/// policy found a file that appeared while this job ran.
///
/// The name was picked before the expensive work. If, meanwhile, a later
/// drop made the picked path a protected input of the batch (D-38), it is
/// never replaced, under any policy: the next counter name is used instead,
/// as with rename-with-counter.
fn finalize(
    ctx: &PipelineCtx,
    spec: &NameSpec,
    mut picked: naming::Picked,
    temp: &mut TempOutput,
) -> Result<Option<PathBuf>, Failure> {
    loop {
        let persisted = if picked.replace == naming::Replace::Yes && !picked.own_input {
            ctx.reservations
                .unless_protected(&picked.path, || temp.persist(&picked.path, picked.replace))
        } else {
            // `Replace::No` never replaces an existing file, protected or
            // not; overwrite-original may replace its own input.
            Some(temp.persist(&picked.path, picked.replace))
        };
        let retry_from = match persisted {
            Some(Ok(())) => {
                let path = picked.path.clone();
                // Claimed until the batch ends, so a later job of the batch
                // does not overwrite it.
                picked.keep();
                return Ok(Some(path));
            }
            // Became a protected input after the name was picked.
            None => picked.counter + 1,
            Some(Err(e)) if e.kind() == io::ErrorKind::AlreadyExists => {
                // Someone created the file meanwhile: apply the policy again.
                if spec.conflict == Conflict::Skip {
                    return Ok(None);
                }
                picked.counter + 1
            }
            Some(Err(e)) => return Err(errors::from_output_io("saving", &picked.path, &e)),
        };
        picked = match naming::pick(&ctx.reservations, spec, retry_from) {
            Ok(p) => p,
            Err(_) => {
                return Err(Failure::new(
                    FailureKind::Other,
                    format!("no free output name for {}", spec.path(1).display()),
                ));
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(i: f64, tp: f64) -> Measurement {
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

    const P: LoudnormParams = LoudnormParams {
        i: -14.0,
        tp: -1.0,
        lra: 11.0,
    };

    #[test]
    fn correction_rules() {
        let plan = GainPlan {
            gain_db: 6.0,
            limited_by_peak: false,
            expected_i: -14.0,
            expected_tp: -3.0,
        };
        assert!(!needs_correction(&m(-14.29, -2.0), &plan, &P));
        assert!(needs_correction(&m(-14.31, -2.0), &plan, &P));
        assert!(needs_correction(&m(-13.6, -2.0), &plan, &P));
        assert!(needs_correction(&m(-14.0, -0.9), &plan, &P));

        // Too quiet: raise by the error.
        let c = corrected_plan(&m(-15.0, -4.0), &plan, &P);
        assert!((c.gain_db - 7.0).abs() < 1e-9);
        assert!(!c.limited_by_peak);
        // Over the ceiling: the cap wins, even if that means turning down.
        let c = corrected_plan(&m(-14.0, -0.5), &plan, &P);
        assert!((c.gain_db - (6.0 - 0.6)).abs() < 1e-9);
        assert!(c.limited_by_peak);
        assert!((c.expected_tp - -1.1).abs() < 1e-9);
    }

    #[test]
    fn supported_extensions() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "a.wav", "b.WAVE", "c.Mp3", "d.opus", "e.AIFC", "f.oga", "g.wma",
        ] {
            let p = dir.path().join(name);
            fs::write(&p, b"").unwrap();
            assert!(is_supported_input(&p), "{name}");
        }
        for name in ["a.txt", "b", "c.mp4", "d.wav.bak"] {
            let p = dir.path().join(name);
            fs::write(&p, b"").unwrap();
            assert!(!is_supported_input(&p), "{name}");
        }
        let d = dir.path().join("folder.wav");
        fs::create_dir(&d).unwrap();
        assert!(!is_supported_input(&d), "folders are rejected");
        assert!(!is_supported_input(&dir.path().join("missing.wav")));
    }

    #[test]
    fn the_write_check_never_deletes_a_file_it_did_not_create() {
        let dir = tempfile::tempdir().unwrap();
        let theirs = dir.path().join(".loudnorm-write-check-a.tmp");
        fs::write(&theirs, b"someone else's").unwrap();
        let mine = dir.path().join(".loudnorm-write-check-b.tmp");
        write_check(dir.path(), [theirs.clone(), mine.clone()].into_iter()).unwrap();
        assert_eq!(fs::read(&theirs).unwrap(), b"someone else's");
        assert!(!mine.exists(), "its own probe file is removed");
        // Only taken names: an error, and still nothing deleted.
        assert!(write_check(dir.path(), [theirs.clone()].into_iter()).is_err());
        assert!(theirs.exists());
        // The real names are fresh each time.
        let a: Vec<_> = write_check_names(dir.path(), JobId(1)).take(3).collect();
        assert_eq!(a.len(), 3);
        assert!(a[0] != a[1] && a[1] != a[2]);
        check_output_dir(dir.path(), JobId(1)).unwrap();
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "only the pre-existing file is left");
    }

    #[test]
    fn verify_window() {
        let plan = |tp: f64, limited: bool| GainPlan {
            gain_db: 0.0,
            limited_by_peak: limited,
            expected_i: -14.0,
            expected_tp: tp,
        };
        assert!(is_risky(&plan(-1.1, true), &P));
        assert!(is_risky(&plan(-1.9, false), &P));
        assert!(!is_risky(&plan(-2.0, false), &P));
        assert!(!is_risky(&plan(-6.0, false), &P));
    }

    #[test]
    fn space_margin() {
        assert_eq!(space_needed(0), 10_000_000);
        assert_eq!(space_needed(100_000_000), 120_000_000);
    }
}
