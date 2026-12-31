//! The queue (phase 4): many dropped files through the per-file pipeline.
//!
//! [`Queue::add`] checks each dropped path (D-05), ignores files already in
//! the queue (§4.4) and queues the rest with the settings snapshot taken at
//! drop time (decision 9). At most `workers` jobs run at once (decision 4);
//! both passes of a file run inside one [`pipeline::run`] call. Every change
//! is reported on one ordered, unbounded [`Event`] channel (decision 6): the
//! UI only reduces events into rows, it never mutates queue state itself.
//!
//! # Event order
//!
//! For each run of a job: [`Event::Queued`], then [`Event::Measuring`] when
//! it starts, [`Event::Normalizing`] with a percentage that only goes up, and
//! [`Event::Verifying`] for verified lossy outputs, then **exactly one**
//! terminal event: [`Event::Done`], [`Event::Failed`], [`Event::Cancelled`]
//! or [`Event::Skipped`]. A retry starts a new run with a new `Queued`.
//! Every change of a row's state is followed by an [`Event::Summary`]
//! (several changes made by one call share one), and [`Event::BatchFinished`]
//! is sent once each time the queue goes from running jobs to running none
//! (but not while a broken engine holds waiting rows back).
//!
//! # Threads
//!
//! [`Queue`] is `Send + Sync`; every method can be called from any thread,
//! including threads outside the runtime. State lives behind one `std`
//! mutex that is never held across an `.await`, and events are sent while it
//! is held, so their order is the order of the state changes. The channel is
//! unbounded: a slow or absent reader never blocks a worker.
//!
//! # Batches and safety (D-38)
//!
//! Every accepted input is registered with [`PipelineCtx::protect_inputs`]
//! before it can start, so no output of the batch can land on it. Finished
//! outputs stay reserved until the batch ends, which is when
//! [`Queue::clear_completed`] leaves no rows behind: then
//! [`PipelineCtx::release_batch`] is called.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::engine::Engine;
use crate::errors::FailureKind;
use crate::journal::Journal;
use crate::pipeline::{self, FileEvent, FileJob, FileOutcome, PipelineCtx};
use crate::settings::Settings;

pub use crate::pipeline::JobId;

/// The most workers the queue ever uses (decision 4).
pub const MAX_WORKERS: usize = 4;

/// The worker count for a machine with `cores` logical cores: half of them,
/// at least 1 and at most [`MAX_WORKERS`] (decision 4). The engine already
/// uses several cores per file.
pub fn workers_for(cores: usize) -> usize {
    (cores / 2).clamp(1, MAX_WORKERS)
}

/// [`workers_for`] this machine. Not user-facing (§4.5).
pub fn default_workers() -> usize {
    workers_for(std::thread::available_parallelism().map_or(1, NonZero::get))
}

/// How a [`Queue`] is set up.
#[derive(Debug, Clone)]
pub struct QueueConfig {
    /// Jobs run at once, clamped to `1..=MAX_WORKERS` (decision 4 holds
    /// whatever the caller asks). Defaults to [`default_workers`].
    pub workers: usize,
    /// This run's crash journal (D-07), which lists temp files. Give the
    /// same journal to the engine as its spawn observer so engine PIDs are
    /// listed too. Get both with [`crate::instance::InstanceLock::recover`],
    /// which sweeps the previous run's leftovers first. `None` runs without
    /// a journal (tests).
    pub journal: Option<Arc<Journal>>,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            workers: default_workers(),
            journal: None,
        }
    }
}

/// Counts of the rows currently in the queue (cleared rows are gone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// Every row: the sum of all the other fields.
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub skipped: usize,
    /// Running now.
    pub active: usize,
    /// Queued and not started yet (including rows held until
    /// [`Queue::start`]).
    pub waiting: usize,
}

/// One change, for the UI to reduce into rows (decision 6).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A row was added, or a retried row is waiting again.
    Queued {
        id: JobId,
        path: PathBuf,
    },
    /// The job started: checks, then the measure pass (no percentage).
    Measuring {
        id: JobId,
    },
    /// Encoding the output, 0–100. Never goes down within one run.
    Normalizing {
        id: JobId,
        percent: f32,
    },
    /// Measuring an encoded lossy output (D-32, D-34, D-36).
    Verifying {
        id: JobId,
    },
    Done {
        id: JobId,
        before_lufs: f64,
        after_lufs: f64,
        /// True peak of the output, dBTP.
        after_tp: f64,
        /// The "after" values are computed for an unverified lossy output
        /// (D-34); the UI shows them as an estimate.
        after_is_estimate: bool,
        /// Quieter than the target to stay under the peak ceiling (D-27).
        limited_by_peak: bool,
        output: PathBuf,
        /// Things for the log that did not stop the job.
        warnings: Vec<String>,
    },
    /// The plain-language message is `kind.message()` (§4.4); `detail` is
    /// shown only on request.
    Failed {
        id: JobId,
        kind: FailureKind,
        detail: String,
    },
    Cancelled {
        id: JobId,
    },
    /// The conflict policy is "skip" and the output name exists.
    Skipped {
        id: JobId,
        reason: String,
    },
    /// The file was dropped again while its row is still in the queue: the
    /// UI highlights the existing row (§4.4).
    Highlight {
        id: JobId,
    },
    /// Rows removed by [`Queue::clear_completed`].
    Cleared {
        ids: Vec<JobId>,
    },
    /// The engine is missing or broken (§4.4): an app-level error, sent
    /// once. The job that hit it becomes a `Failed` row (kind `Other`).
    /// No new jobs start afterwards and [`Queue::retry`] is refused;
    /// waiting rows stay waiting, and no `BatchFinished` is sent while they
    /// do (running jobs finish or are cancelled by the app).
    EngineBroken {
        detail: String,
    },
    Summary(Summary),
    /// The queue went from running jobs to running none.
    BatchFinished {
        summary: Summary,
    },
}

/// Where a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobState {
    Waiting,
    Running,
    Done,
    Failed,
    Cancelled,
    Skipped,
}

impl JobState {
    /// `true` for the terminal states, which [`Queue::clear_completed`]
    /// removes.
    pub fn is_finished(self) -> bool {
        !matches!(self, Self::Waiting | Self::Running)
    }
}

/// Why a dropped path was not queued (§4.4, D-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RejectReason {
    /// Folders are not searched for files (§4.5).
    Folder,
    /// Not one of [`pipeline::SUPPORTED_EXTENSIONS`].
    NotAudio,
    /// Nothing at that path, or it cannot be looked at.
    NotFound,
    /// Exists, but is not a regular file (a FIFO, socket or device):
    /// opening it could block forever.
    NotAFile,
    /// The queue is shutting down.
    ShuttingDown,
}

impl RejectReason {
    /// The short text for the brief drop-time notice.
    pub fn message(self) -> &'static str {
        match self {
            Self::Folder => "Folders can't be added; drop the files inside",
            Self::NotAudio => "Not an audio file",
            Self::NotFound => "File not found",
            Self::NotAFile => "Not a regular file",
            Self::ShuttingDown => "The app is closing",
        }
    }
}

/// A dropped path that was not queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub path: PathBuf,
    pub reason: RejectReason,
}

/// What [`Queue::add`] did with each dropped path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddResult {
    /// New rows, in drop order.
    pub accepted: Vec<JobId>,
    /// Never queued, each with a reason.
    pub rejected: Vec<Rejection>,
    /// Existing rows of files dropped again (an [`Event::Highlight`] was
    /// sent for each).
    pub duplicates: Vec<JobId>,
}

/// The pool of workers. See the module docs.
///
/// Create it inside a tokio runtime: jobs run on that runtime. Dropping the
/// queue cancels the running jobs (they still clean up and report).
///
/// **Close the queue before its runtime ends**: call [`Queue::close`] or
/// [`Queue::shutdown`] (and let it finish) before shutting the runtime
/// down. A job the runtime drops before its first poll never reports, and
/// its row stays `Running`; a job dropped later reports `Cancelled` and its
/// pipeline guards remove its partial output.
pub struct Queue {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Queue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Queue")
            .field("workers", &self.inner.workers)
            .field("summary", &self.summary())
            .finish_non_exhaustive()
    }
}

struct Inner {
    engine: Arc<dyn Engine>,
    ctx: PipelineCtx,
    workers: usize,
    runtime: Handle,
    /// Parent of every job's token: cancelled when the queue is dropped.
    root: CancellationToken,
    /// The number of running jobs, for [`Queue::shutdown`] to wait on.
    running: watch::Sender<usize>,
    state: Mutex<State>,
}

struct State {
    /// Only sent to while the state is locked, so events are in order.
    events: mpsc::UnboundedSender<Event>,
    next_id: u64,
    rows: BTreeMap<JobId, Row>,
    /// Dedupe keys of the rows, for duplicate drops.
    keys: HashMap<DedupeKey, JobId>,
    /// Rows ready to start, oldest first. May hold stale ids (cancelled or
    /// cleared rows); they are skipped.
    pending: VecDeque<JobId>,
    running: usize,
    engine_broken: bool,
    closed: bool,
    /// Jobs have run since the last [`Event::BatchFinished`].
    busy: bool,
}

struct Row {
    /// As dropped; given to the pipeline and shown in the UI.
    path: PathBuf,
    key: DedupeKey,
    /// The settings at drop time (decision 9), also used by retries.
    snapshot: Arc<Settings>,
    state: JobState,
    /// Waiting for [`Queue::start`] ("start on drop" was off).
    held: bool,
    /// Counts runs, so a late event of an earlier run is never applied.
    run: u64,
    cancel: Option<CancellationToken>,
    /// The highest percentage sent in this run.
    percent: f32,
}

impl State {
    fn emit(&self, e: Event) {
        // The receiver may be gone (the app is closing); nothing to do then.
        let _ = self.events.send(e);
    }

    fn summary(&self) -> Summary {
        let mut s = Summary {
            total: self.rows.len(),
            ..Summary::default()
        };
        for row in self.rows.values() {
            match row.state {
                JobState::Waiting => s.waiting += 1,
                JobState::Running => s.active += 1,
                JobState::Done => s.done += 1,
                JobState::Failed => s.failed += 1,
                JobState::Cancelled => s.cancelled += 1,
                JobState::Skipped => s.skipped += 1,
            }
        }
        s
    }

    /// Cancels a waiting row now; fires a running row's token (its
    /// `Cancelled` comes when the pipeline has cleaned up). Returns `true`
    /// if the row changed state.
    fn cancel_row(&mut self, id: JobId) -> bool {
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        match row.state {
            JobState::Waiting => {
                row.state = JobState::Cancelled;
                row.held = false;
                self.emit(Event::Cancelled { id });
                true
            }
            JobState::Running => {
                if let Some(token) = &row.cancel {
                    token.cancel();
                }
                false
            }
            _ => false,
        }
    }
}

impl Queue {
    /// A queue running `workers` jobs at once, with no crash journal. See
    /// [`Queue::with_config`].
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime.
    pub fn new(engine: Arc<dyn Engine>, workers: usize) -> (Queue, mpsc::UnboundedReceiver<Event>) {
        Self::with_config(
            engine,
            QueueConfig {
                workers,
                journal: None,
            },
        )
    }

    /// A queue set up by `config`, and the receiving end of its events.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime: jobs are spawned on the current one.
    pub fn with_config(
        engine: Arc<dyn Engine>,
        config: QueueConfig,
    ) -> (Queue, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let ctx = config
            .journal
            .map_or_else(PipelineCtx::without_journal, PipelineCtx::new);
        let inner = Inner {
            engine,
            ctx,
            workers: config.workers.clamp(1, MAX_WORKERS),
            runtime: Handle::current(),
            root: CancellationToken::new(),
            running: watch::Sender::new(0),
            state: Mutex::new(State {
                events: tx,
                next_id: 1,
                rows: BTreeMap::new(),
                keys: HashMap::new(),
                pending: VecDeque::new(),
                running: 0,
                engine_broken: false,
                closed: false,
                busy: false,
            }),
        };
        (
            Queue {
                inner: Arc::new(inner),
            },
            rx,
        )
    }

    /// The number of jobs run at once.
    pub fn workers(&self) -> usize {
        self.inner.workers
    }

    /// Current counts.
    pub fn summary(&self) -> Summary {
        self.inner.lock().summary()
    }

    /// The state of row `id`, or `None` if there is no such row (cleared).
    pub fn state(&self, id: JobId) -> Option<JobState> {
        self.inner.lock().rows.get(&id).map(|r| r.state)
    }

    /// Checks and queues dropped paths. Folders and non-audio files are
    /// rejected with a reason (D-05); a file already in the queue (the same
    /// file on disk, however it is spelled: symlinks, `.` and `..`, letter
    /// case on a case-insensitive volume, hard links) is not queued again,
    /// its row is highlighted instead.
    ///
    /// Every file system lookup happens before the queue's lock is taken,
    /// so a slow (network) volume delays only this call, never the events
    /// or the other methods.
    ///
    /// Every new row keeps `snapshot` for all its runs (decision 9). If
    /// `snapshot.start_on_drop` is off, new rows wait for [`Queue::start`].
    pub fn add(&self, paths: Vec<PathBuf>, snapshot: Arc<Settings>) -> AddResult {
        let mut result = AddResult::default();
        // File system checks happen before taking the lock.
        let mut candidates = Vec::with_capacity(paths.len());
        for path in paths {
            if pipeline::is_supported_input(&path) {
                let key = dedupe_key(&path);
                candidates.push((path, key));
            } else {
                let reason = reject_reason(&path);
                result.rejected.push(Rejection { path, reason });
            }
        }

        let inner = &self.inner;
        let prepared = inner
            .ctx
            .prepare_protection(candidates.iter().map(|(p, _)| p.as_path()));
        let mut st = inner.lock();
        if st.closed {
            result
                .rejected
                .extend(candidates.into_iter().map(|(path, _)| Rejection {
                    path,
                    reason: RejectReason::ShuttingDown,
                }));
            return result;
        }
        // Protected under the lock, so a concurrent `clear_completed`
        // cannot release the batch between protecting and queueing.
        inner.ctx.protect_prepared(prepared);
        let held = !snapshot.start_on_drop;
        for (path, key) in candidates {
            if let Some(&id) = st.keys.get(&key) {
                result.duplicates.push(id);
                st.emit(Event::Highlight { id });
                continue;
            }
            let id = JobId(st.next_id);
            st.next_id += 1;
            st.keys.insert(key.clone(), id);
            st.rows.insert(
                id,
                Row {
                    path: path.clone(),
                    key,
                    snapshot: Arc::clone(&snapshot),
                    state: JobState::Waiting,
                    held,
                    run: 0,
                    cancel: None,
                    percent: 0.0,
                },
            );
            if !held {
                st.pending.push_back(id);
            }
            st.emit(Event::Queued { id, path });
            result.accepted.push(id);
        }
        if !result.accepted.is_empty() {
            inner.settle(&mut st);
        }
        result
    }

    /// Starts rows that are waiting because "start on drop" was off.
    pub fn start(&self) {
        let inner = &self.inner;
        let mut st = inner.lock();
        let held: Vec<JobId> = st
            .rows
            .iter()
            .filter(|(_, r)| r.held && r.state == JobState::Waiting)
            .map(|(&id, _)| id)
            .collect();
        if held.is_empty() {
            return;
        }
        for id in held {
            if let Some(row) = st.rows.get_mut(&id) {
                row.held = false;
            }
            st.pending.push_back(id);
        }
        inner.settle(&mut st);
    }

    /// Cancels one row. A waiting row is `Cancelled` at once; a running
    /// row's engine is stopped and `Cancelled` follows once its partial
    /// output is removed. Finished rows are left alone.
    pub fn cancel(&self, id: JobId) {
        let inner = &self.inner;
        let mut st = inner.lock();
        if st.cancel_row(id) {
            inner.settle(&mut st);
        }
    }

    /// Cancels every row, as [`Queue::cancel`] does.
    pub fn cancel_all(&self) {
        let inner = &self.inner;
        let mut st = inner.lock();
        let ids: Vec<JobId> = st.rows.keys().copied().collect();
        let mut changed = false;
        for id in ids {
            changed |= st.cancel_row(id);
        }
        if changed {
            inner.settle(&mut st);
        }
    }

    /// Runs a `Failed` or `Cancelled` row again, with the settings snapshot
    /// it was dropped with (decision 9). Returns `true` if the row is
    /// queued again; `false` (and nothing changes, no event) for other rows,
    /// a closed queue, or while the engine is broken (it could only wait).
    pub fn retry(&self, id: JobId) -> bool {
        let inner = &self.inner;
        let mut st = inner.lock();
        if st.closed || st.engine_broken {
            return false;
        }
        let Some(row) = st.rows.get_mut(&id) else {
            return false;
        };
        if !matches!(row.state, JobState::Failed | JobState::Cancelled) {
            return false;
        }
        row.state = JobState::Waiting;
        row.held = false;
        let path = row.path.clone();
        st.pending.push_back(id);
        st.emit(Event::Queued { id, path });
        inner.settle(&mut st);
        true
    }

    /// Removes the Done, Failed, Cancelled and Skipped rows. If no rows are
    /// left, the batch ends: its protected inputs and reserved outputs are
    /// released (D-38).
    pub fn clear_completed(&self) {
        let inner = &self.inner;
        let mut st = inner.lock();
        let ids: Vec<JobId> = st
            .rows
            .iter()
            .filter(|(_, r)| r.state.is_finished())
            .map(|(&id, _)| id)
            .collect();
        for id in &ids {
            if let Some(row) = st.rows.remove(id) {
                st.keys.remove(&row.key);
            }
        }
        if st.rows.is_empty() {
            st.pending.clear();
            inner.ctx.release_batch();
        }
        if !ids.is_empty() {
            st.emit(Event::Cleared { ids });
            inner.settle(&mut st);
        }
    }

    /// Cancels everything, refuses new work, and waits up to `grace` for
    /// running jobs to clean up. Returns `true` if they all did in time.
    /// The `&self` form of [`Queue::shutdown`], for a queue that is shared.
    pub async fn close(&self, grace: Duration) -> bool {
        let mut running = self.inner.running.subscribe();
        {
            let inner = &self.inner;
            let mut st = inner.lock();
            st.closed = true;
            let ids: Vec<JobId> = st.rows.keys().copied().collect();
            for id in ids {
                st.cancel_row(id);
            }
            inner.settle(&mut st);
        }
        tokio::time::timeout(grace, running.wait_for(|&n| n == 0))
            .await
            .is_ok_and(|r| r.is_ok())
    }

    /// Cancels everything and waits up to `grace` for the running jobs to
    /// stop their engines and delete their partial outputs.
    pub async fn shutdown(self, grace: Duration) {
        self.close(grace).await;
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.inner.lock().closed = true;
        self.inner.root.cancel();
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// After a state change: report the counts, start what may start, and
    /// report the end of a batch.
    fn settle(self: &Arc<Self>, st: &mut State) {
        st.emit(Event::Summary(st.summary()));
        self.pump(st);
        // While the engine is broken, rows it holds back are not "finished":
        // no BatchFinished (so no "batch complete" notification) until they
        // are cancelled or cleared.
        let held_by_broken_engine = st.engine_broken
            && st
                .rows
                .values()
                .any(|r| r.state == JobState::Waiting && !r.held);
        if st.busy && st.running == 0 && !held_by_broken_engine {
            st.busy = false;
            st.emit(Event::BatchFinished {
                summary: st.summary(),
            });
        }
        self.running.send_replace(st.running);
    }

    /// Starts pending rows while a worker is free.
    fn pump(self: &Arc<Self>, st: &mut State) {
        while st.running < self.workers && !st.engine_broken && !st.closed {
            let Some(id) = st.pending.pop_front() else {
                break;
            };
            let Some(row) = st.rows.get_mut(&id) else {
                continue;
            };
            if row.state != JobState::Waiting || row.held {
                continue;
            }
            let token = self.root.child_token();
            row.state = JobState::Running;
            row.run += 1;
            row.percent = -1.0;
            row.cancel = Some(token.clone());
            let run = row.run;
            let job = FileJob {
                id,
                input: row.path.clone(),
                settings: Arc::clone(&row.snapshot),
            };
            st.running += 1;
            st.busy = true;
            st.emit(Event::Measuring { id });
            st.emit(Event::Summary(st.summary()));
            self.runtime
                .spawn(run_job(Arc::clone(self), id, run, job, token));
        }
    }

    /// A progress event from the pipeline of row `id`, run `run`.
    fn progress(&self, id: JobId, run: u64, e: FileEvent) {
        let mut st = self.lock();
        let Some(row) = st.rows.get_mut(&id) else {
            return;
        };
        if row.run != run || row.state != JobState::Running {
            return;
        }
        let event = match e {
            // `Measuring` was sent when the job started.
            FileEvent::Checking | FileEvent::Measuring => return,
            FileEvent::Normalizing(p) => {
                let p = if p.is_nan() { 0.0 } else { p.clamp(0.0, 100.0) };
                // A lossy correction encodes again from 0 (D-32); the bar
                // does not go back.
                if p <= row.percent {
                    return;
                }
                row.percent = p;
                Event::Normalizing { id, percent: p }
            }
            FileEvent::Verifying => Event::Verifying { id },
        };
        st.emit(event);
    }

    /// Row `id`'s run `run` ended with `outcome`.
    fn finish(self: &Arc<Self>, id: JobId, run: u64, outcome: FileOutcome) {
        let mut st = self.lock();
        st.running -= 1;
        let current = st
            .rows
            .get(&id)
            .is_some_and(|r| r.run == run && r.state == JobState::Running);
        if current {
            let (state, event) = match outcome {
                FileOutcome::Done {
                    before_lufs,
                    after_lufs,
                    after_tp,
                    limited_by_peak,
                    after_is_estimate,
                    output,
                    warnings,
                } => (
                    JobState::Done,
                    Event::Done {
                        id,
                        before_lufs,
                        after_lufs,
                        after_tp,
                        after_is_estimate,
                        limited_by_peak,
                        output,
                        warnings,
                    },
                ),
                FileOutcome::Failed(f) => (
                    JobState::Failed,
                    Event::Failed {
                        id,
                        kind: f.kind,
                        detail: f.detail,
                    },
                ),
                FileOutcome::Cancelled => (JobState::Cancelled, Event::Cancelled { id }),
                FileOutcome::Skipped { reason } => {
                    (JobState::Skipped, Event::Skipped { id, reason })
                }
                FileOutcome::EngineBroken(detail) => {
                    // The row fails (with a retry); the app-level error is
                    // sent once.
                    let row_detail = format!("The audio engine is broken: {detail}");
                    if !st.engine_broken {
                        st.engine_broken = true;
                        st.emit(Event::EngineBroken { detail });
                    }
                    (
                        JobState::Failed,
                        Event::Failed {
                            id,
                            kind: FailureKind::Other,
                            detail: row_detail,
                        },
                    )
                }
            };
            if let Some(row) = st.rows.get_mut(&id) {
                row.state = state;
                row.cancel = None;
            }
            st.emit(event);
        }
        self.settle(&mut st);
    }
}

/// Runs one job and reports how it ended, even if the pipeline panics or
/// the runtime drops the task.
async fn run_job(inner: Arc<Inner>, id: JobId, run: u64, job: FileJob, cancel: CancellationToken) {
    let mut finish = Finish {
        inner: Arc::clone(&inner),
        id,
        run,
        outcome: None,
    };
    let engine = Arc::clone(&inner.engine);
    let outcome = pipeline::run(job, engine, &inner.ctx, cancel, |e| {
        inner.progress(id, run, e);
    })
    .await;
    finish.outcome = Some(outcome);
}

/// Reports the end of a job when dropped.
struct Finish {
    inner: Arc<Inner>,
    id: JobId,
    run: u64,
    outcome: Option<FileOutcome>,
}

impl Drop for Finish {
    fn drop(&mut self) {
        let outcome = self.outcome.take().unwrap_or_else(|| {
            if std::thread::panicking() {
                FileOutcome::Failed(crate::errors::Failure::new(
                    FailureKind::Other,
                    "internal error: the job stopped unexpectedly",
                ))
            } else {
                // The runtime dropped the task (it is shutting down); the
                // pipeline's guards have removed the partial output.
                FileOutcome::Cancelled
            }
        });
        self.inner.finish(self.id, self.run, outcome);
    }
}

/// Why `path` failed [`pipeline::is_supported_input`].
fn reject_reason(path: &Path) -> RejectReason {
    match fs::metadata(path) {
        Ok(m) if m.is_dir() => RejectReason::Folder,
        Ok(m) if !m.is_file() && has_supported_extension(path) => RejectReason::NotAFile,
        Ok(_) => RejectReason::NotAudio,
        Err(e) if e.kind() == io::ErrorKind::NotFound => RejectReason::NotFound,
        // It exists but cannot be looked at; say what the name says.
        Err(_) if has_supported_extension(path) => RejectReason::NotFound,
        Err(_) => RejectReason::NotAudio,
    }
}

fn has_supported_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| pipeline::SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// What makes two dropped paths the same file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum DedupeKey {
    /// The file's identity on disk (device and inode on Unix, volume serial
    /// and file index on Windows), the identity of the folder it resolves
    /// to, and its resolved name, case-folded: one key per *path*, however
    /// it is spelled. Two spellings of one path on a case-insensitive volume
    /// match (same file, same folder, same folded name); a symlink matches
    /// its target; `..` and `.` resolve away. Two files whose names differ
    /// only in case on a case-sensitive volume do not match (different
    /// identities), and neither do hard links of one file under other names
    /// or in other folders (`snap1/track.flac`, `snap2/track.flac`): they
    /// are separate files to the user, as before P6.
    File {
        volume: u64,
        index: u64,
        folder: (u64, u64),
        name: String,
    },
    /// No identity available: the canonical path, case-folded where the OS
    /// usually ignores case.
    Path(OsString),
}

/// The duplicate key of a dropped file (see [`DedupeKey`]).
fn dedupe_key(path: &Path) -> DedupeKey {
    let resolved = fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned());
    let folder = resolved.parent().and_then(file_identity);
    if let (Some((volume, index)), Some(folder)) = (file_identity(path), folder) {
        let name = resolved
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        return DedupeKey::File {
            volume,
            index,
            folder,
            name,
        };
    }
    DedupeKey::Path(if cfg!(any(windows, target_os = "macos")) {
        resolved.to_string_lossy().to_lowercase().into()
    } else {
        resolved.into_os_string()
    })
}

#[cfg(unix)]
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path).ok()?;
    Some((m.dev(), m.ino()))
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 FFI: GetFileInformationByHandle for the file index"
)]
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    };
    // Attributes only, any sharing; backup semantics so folders open too.
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle belongs to `file`, which is open for the whole
    // call; `info` is a live, correctly typed out-parameter.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) };
    if ok == 0 {
        return None;
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some((u64::from(info.dwVolumeSerialNumber), index))
}

#[cfg(not(any(unix, windows)))]
fn file_identity(_: &Path) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_count_follows_decision_4() {
        assert_eq!(workers_for(0), 1);
        assert_eq!(workers_for(1), 1);
        assert_eq!(workers_for(2), 1);
        assert_eq!(workers_for(4), 2);
        assert_eq!(workers_for(6), 3);
        assert_eq!(workers_for(8), 4);
        assert_eq!(workers_for(16), 4);
        assert_eq!(workers_for(128), 4);
        let d = default_workers();
        assert!((1..=MAX_WORKERS).contains(&d));
    }

    #[test]
    fn queue_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<Queue>();
        check::<AddResult>();
        check::<Event>();
    }
}
