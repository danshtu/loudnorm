//! Queue tests (phase 4).
//!
//! - `fake::` runs the queue on P3's fake engine, wrapped to record
//!   concurrency and to make jobs slow. These also run under
//!   ThreadSanitizer in CI (`cargo test --test queue -- fake::`).
//! - `real::` runs the pinned engine (skipped locally without it, failing
//!   in CI).
//! - `instance::` checks the single-instance lock across processes.
//!
//! Every test checks the whole event stream with [`model::Model`]: per-job
//! order, exactly one terminal event per run, every `Summary` matching the
//! events before it, and `BatchFinished` counts.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use loudnorm_core::queue::Event;
use tokio::sync::mpsc::UnboundedReceiver;

/// Receives events until `done` returns `true` for one (included), or
/// panics after `timeout`. Every event is checked by `model`.
async fn recv_until(
    rx: &mut UnboundedReceiver<Event>,
    model: &mut model::Model,
    timeout: Duration,
    mut done: impl FnMut(&Event, &model::Model) -> bool,
) -> Vec<Event> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let e = match tokio::time::timeout(left, rx.recv()).await {
            Ok(Some(e)) => e,
            Ok(None) => panic!("event channel closed; seen so far: {seen:#?}"),
            Err(_) => panic!("timed out after {timeout:?}; seen so far: {seen:#?}"),
        };
        model.apply(&e);
        let stop = done(&e, model);
        seen.push(e);
        if stop {
            return seen;
        }
    }
}

/// Receives until the next `BatchFinished`.
async fn until_batch_finished(
    rx: &mut UnboundedReceiver<Event>,
    model: &mut model::Model,
    timeout: Duration,
) -> Vec<Event> {
    recv_until(rx, model, timeout, |e, _| {
        matches!(e, Event::BatchFinished { .. })
    })
    .await
}

/// Checks that nothing more arrives within `wait`.
async fn assert_quiet(rx: &mut UnboundedReceiver<Event>, wait: Duration) {
    if let Ok(Some(e)) = tokio::time::timeout(wait, rx.recv()).await {
        panic!("unexpected event {e:?}");
    }
}

/// Writes a small stand-in input (the fake engine never reads it).
fn touch(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, b"not really audio").unwrap();
    p
}

mod model {
    //! A reference model of the event stream.

    use std::collections::{BTreeMap, HashMap};

    use loudnorm_core::queue::{Event, JobId, JobState, Summary};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Row {
        Waiting,
        Running,
        Finished(JobState),
    }

    #[derive(Debug, Default)]
    pub struct Model {
        pub rows: BTreeMap<JobId, Row>,
        last_percent: HashMap<JobId, f32>,
        /// Terminal events per job, over all its runs.
        pub terminals: HashMap<JobId, usize>,
        /// Runs started per job (`Measuring` events).
        pub starts: HashMap<JobId, usize>,
        pub verifying: usize,
        pub highlights: Vec<JobId>,
        pub batch_finished: usize,
        pub engine_broken: usize,
        pub summaries: usize,
        /// The largest `active` count any `Summary` reported.
        pub peak_active: usize,
    }

    impl Model {
        pub fn summary(&self) -> Summary {
            let mut s = Summary {
                total: self.rows.len(),
                ..Summary::default()
            };
            for r in self.rows.values() {
                match r {
                    Row::Waiting => s.waiting += 1,
                    Row::Running => s.active += 1,
                    Row::Finished(JobState::Done) => s.done += 1,
                    Row::Finished(JobState::Failed) => s.failed += 1,
                    Row::Finished(JobState::Cancelled) => s.cancelled += 1,
                    Row::Finished(JobState::Skipped) => s.skipped += 1,
                    Row::Finished(other) => panic!("not a terminal state: {other:?}"),
                }
            }
            s
        }

        pub fn state(&self, id: JobId) -> Option<Row> {
            self.rows.get(&id).copied()
        }

        pub fn finished(&self, ids: &[JobId]) -> bool {
            ids.iter()
                .all(|id| matches!(self.rows.get(id), Some(Row::Finished(_))))
        }

        fn row(&self, id: JobId, e: &Event) -> Row {
            *self
                .rows
                .get(&id)
                .unwrap_or_else(|| panic!("{e:?} for an unknown row"))
        }

        fn terminal(&mut self, id: JobId, state: JobState, e: &Event) {
            let row = self.row(id, e);
            let ok = match state {
                JobState::Cancelled => matches!(row, Row::Waiting | Row::Running),
                _ => row == Row::Running,
            };
            assert!(ok, "{e:?} while the row is {row:?}");
            self.rows.insert(id, Row::Finished(state));
            *self.terminals.entry(id).or_default() += 1;
        }

        pub fn apply(&mut self, e: &Event) {
            match e {
                Event::Queued { id, .. } => {
                    let prev = self.rows.get(id);
                    assert!(
                        matches!(
                            prev,
                            None | Some(Row::Finished(JobState::Failed | JobState::Cancelled))
                        ),
                        "{e:?} while the row is {prev:?}"
                    );
                    self.rows.insert(*id, Row::Waiting);
                    self.last_percent.remove(id);
                }
                Event::Measuring { id } => {
                    let row = self.row(*id, e);
                    assert_eq!(row, Row::Waiting, "{e:?}");
                    self.rows.insert(*id, Row::Running);
                    *self.starts.entry(*id).or_default() += 1;
                }
                Event::Normalizing { id, percent } => {
                    assert_eq!(self.row(*id, e), Row::Running, "{e:?}");
                    assert!((0.0..=100.0).contains(percent), "{e:?}");
                    let last = self.last_percent.insert(*id, *percent);
                    if let Some(last) = last {
                        assert!(*percent > last, "progress went from {last} to {percent}");
                    }
                }
                Event::Verifying { id } => {
                    assert_eq!(self.row(*id, e), Row::Running, "{e:?}");
                    self.verifying += 1;
                }
                Event::Done { id, .. } => self.terminal(*id, JobState::Done, e),
                Event::Failed { id, .. } => self.terminal(*id, JobState::Failed, e),
                Event::Skipped { id, .. } => self.terminal(*id, JobState::Skipped, e),
                Event::Cancelled { id } => self.terminal(*id, JobState::Cancelled, e),
                Event::Highlight { id } => {
                    self.row(*id, e);
                    self.highlights.push(*id);
                }
                Event::Cleared { ids } => {
                    for id in ids {
                        let row = self.row(*id, e);
                        assert!(matches!(row, Row::Finished(_)), "{e:?}: {id} is {row:?}");
                        self.rows.remove(id);
                    }
                }
                Event::EngineBroken { .. } => self.engine_broken += 1,
                Event::Summary(s) => {
                    assert_eq!(*s, self.summary(), "Summary disagrees with the events");
                    self.summaries += 1;
                    self.peak_active = self.peak_active.max(s.active);
                }
                Event::BatchFinished { summary } => {
                    assert_eq!(*summary, self.summary(), "BatchFinished summary");
                    assert_eq!(summary.active, 0, "{e:?}");
                    self.batch_finished += 1;
                }
            }
        }
    }
}

mod fake {
    //! The queue on the fake engine.

    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use loudnorm_core::engine::{
        Engine, EngineError, EngineInfo, LoudnormParams, Measurement, NormalizeJob, Probe,
    };
    use loudnorm_core::errors::FailureKind;
    use loudnorm_core::pipeline::{FileOutcome, PipelineCtx};
    use loudnorm_core::queue::{
        AddResult, Event, JobId, JobState, Queue, QueueConfig, RejectReason, workers_for,
    };
    use loudnorm_core::settings::{Conflict, Naming, Settings};
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use super::common::fake::{FakeEngine, measurement, mp3_probe, wav_probe};
    use super::common::pipe::partials;
    use super::model::{Model, Row};
    use super::*;

    type DelayFn = dyn Fn(&Path) -> Duration + Send + Sync;

    /// P3's [`FakeEngine`], plus: each measure and normalize call first
    /// waits for `delay(input)` (cancellable), and the number of jobs inside
    /// an engine call is recorded. A job makes one call at a time, so the
    /// peak is the peak number of jobs running at once.
    struct Tracked {
        fake: FakeEngine,
        delay: Box<DelayFn>,
        /// Overrides `delay` for normalize calls.
        normalize_delay: Option<Box<DelayFn>>,
        current: AtomicUsize,
        peak: AtomicUsize,
        calls: AtomicUsize,
        probed: Mutex<Vec<std::path::PathBuf>>,
    }

    struct InFlight<'a>(&'a Tracked);

    impl Drop for InFlight<'_> {
        fn drop(&mut self) {
            self.0.current.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl Tracked {
        fn new(fake: FakeEngine) -> Self {
            Self {
                fake,
                delay: Box::new(|_| Duration::ZERO),
                current: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                calls: AtomicUsize::new(0),
                probed: Mutex::new(Vec::new()),
                normalize_delay: None,
            }
        }

        fn with_delay(mut self, f: impl Fn(&Path) -> Duration + Send + Sync + 'static) -> Self {
            self.delay = Box::new(f);
            self
        }

        /// Separate delays for measure (and verify) and normalize calls.
        fn with_phase_delays(mut self, measure: Duration, normalize: Duration) -> Self {
            self.delay = Box::new(move |_| measure);
            self.normalize_delay = Some(Box::new(move |_| normalize));
            self
        }

        fn peak(&self) -> usize {
            self.peak.load(Ordering::SeqCst)
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn enter(&self) -> InFlight<'_> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let now = self.current.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            InFlight(self)
        }

        async fn pause(&self, d: Duration, cancel: &CancellationToken) -> Result<(), EngineError> {
            if d.is_zero() {
                return Ok(());
            }
            tokio::select! {
                () = tokio::time::sleep(d) => Ok(()),
                () = cancel.cancelled() => Err(EngineError::Cancelled),
            }
        }
    }

    #[async_trait]
    impl Engine for Tracked {
        async fn probe(&self, input: &Path) -> Result<Probe, EngineError> {
            let _in = self.enter();
            self.probed.lock().unwrap().push(input.to_owned());
            self.fake.probe(input).await
        }

        async fn measure(
            &self,
            input: &Path,
            p: &LoudnormParams,
            cancel: &CancellationToken,
        ) -> Result<Measurement, EngineError> {
            let _in = self.enter();
            self.pause((self.delay)(input), cancel).await?;
            self.fake.measure(input, p, cancel).await
        }

        async fn normalize(
            &self,
            job: &NormalizeJob,
            progress: &mpsc::Sender<f32>,
            cancel: &CancellationToken,
        ) -> Result<Measurement, EngineError> {
            let _in = self.enter();
            let d = match &self.normalize_delay {
                Some(f) => f(&job.input),
                None => (self.delay)(&job.input),
            };
            self.pause(d, cancel).await?;
            self.fake.normalize(job, progress, cancel).await
        }

        async fn self_check(&self) -> Result<EngineInfo, EngineError> {
            self.fake.self_check().await
        }
    }

    fn name_has(p: &Path, s: &str) -> bool {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().contains(s))
    }

    /// Probes `.mp3` names as MP3 and everything else as WAV.
    fn by_extension(p: &Path) -> Result<Probe, EngineError> {
        if p.extension().is_some_and(|e| e == "mp3") {
            Ok(mp3_probe())
        } else {
            Ok(wav_probe())
        }
    }

    fn slow(d: Duration) -> impl Fn(&Path) -> Duration + Send + Sync + 'static {
        move |_| d
    }

    fn settings() -> Arc<Settings> {
        Arc::new(Settings::default())
    }

    fn held() -> Arc<Settings> {
        Arc::new(Settings {
            start_on_drop: false,
            ..Settings::default()
        })
    }

    fn files(dir: &Path, n: usize, prefix: &str) -> Vec<PathBuf> {
        (0..n)
            .map(|i| touch(dir, &format!("{prefix}{i:02}.wav")))
            .collect()
    }

    fn start(engine: Arc<Tracked>, workers: usize) -> (Queue, mpsc::UnboundedReceiver<Event>) {
        Queue::new(engine, workers)
    }

    // ---- parallelism (decision 4) ----

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn never_more_than_n_jobs_run_at_once() {
        for n in 1..=4 {
            let dir = tempfile::tempdir().unwrap();
            let engine = Arc::new(
                Tracked::new(FakeEngine::ok(wav_probe()))
                    .with_delay(slow(Duration::from_millis(40))),
            );
            let (q, mut rx) = start(engine.clone(), n);
            assert_eq!(q.workers(), n);
            let added = q.add(files(dir.path(), 3 * n, "f"), settings());
            assert_eq!(added.accepted.len(), 3 * n);
            let mut m = Model::default();
            until_batch_finished(&mut rx, &mut m, Duration::from_secs(30)).await;
            assert_eq!(engine.peak(), n, "peak concurrency with {n} workers");
            assert_eq!(m.peak_active, n, "peak `active` in Summary events");
            assert_eq!(m.summary().done, 3 * n);
            assert_eq!(m.batch_finished, 1);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_count_is_clamped_whatever_the_caller_asks() {
        let engine = || Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        assert_eq!(start(engine(), 0).0.workers(), 1);
        assert_eq!(start(engine(), 4).0.workers(), 4);
        assert_eq!(start(engine(), 5).0.workers(), 4);
        assert_eq!(start(engine(), 64).0.workers(), 4);

        // And the limit holds at run time.
        let dir = tempfile::tempdir().unwrap();
        let tracked = Arc::new(
            Tracked::new(FakeEngine::ok(wav_probe())).with_delay(slow(Duration::from_millis(40))),
        );
        let (q, mut rx) = start(tracked.clone(), 16);
        q.add(files(dir.path(), 12, "c"), settings());
        let mut m = Model::default();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(30)).await;
        assert_eq!(tracked.peak(), 4);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn default_config_uses_half_the_cores_up_to_four() {
        let cores = std::thread::available_parallelism().unwrap().get();
        let n = workers_for(cores);
        // 4 cores → 2, 16 cores → 4 (and the formula, unit-tested in
        // `queue.rs`).
        assert_eq!(workers_for(4), 2);
        assert_eq!(workers_for(16), 4);
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(
            Tracked::new(FakeEngine::ok(wav_probe())).with_delay(slow(Duration::from_millis(40))),
        );
        let (q, mut rx) = Queue::with_config(engine.clone(), QueueConfig::default());
        assert_eq!(q.workers(), n, "{cores} cores");
        q.add(files(dir.path(), 3 * n, "f"), settings());
        let mut m = Model::default();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(30)).await;
        assert_eq!(engine.peak(), n, "{cores} cores");
    }

    // ---- event order (decision 6), 200 runs ----

    /// The outcome each file of the mixed batch is set up for.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Plan {
        Done,
        /// MP3 close to the ceiling: verified and corrected (repeats
        /// `Normalizing` from 0, which the queue must not pass on).
        DoneVerified,
        Fail,
        Skip,
        /// Cancelled while waiting: always `Cancelled`.
        CancelWaiting,
        /// Cancelled from another thread at some point: `Cancelled`, or
        /// `Done` if it finished first.
        CancelRacing,
    }

    fn plan_for(i: usize) -> Plan {
        match i {
            36.. => Plan::CancelWaiting,
            _ => match i % 5 {
                0 => Plan::Done,
                1 => Plan::Fail,
                2 => Plan::Skip,
                3 => Plan::DoneVerified,
                _ => Plan::CancelRacing,
            },
        }
    }

    async fn mixed_batch(run: usize) {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        let mut plans = Vec::new();
        for i in 0..40 {
            let plan = plan_for(i);
            let ext = if plan == Plan::DoneVerified {
                "mp3"
            } else {
                "wav"
            };
            let stem = format!("{plan:?}-{i:02}").to_lowercase();
            let p = touch(dir.path(), &format!("{stem}.{ext}"));
            if plan == Plan::Skip {
                // The output name exists, and the policy is "skip".
                touch(dir.path(), &format!("{stem}_normalized.{ext}"));
            }
            paths.push(p);
            plans.push(plan);
        }
        let fake = FakeEngine::ok(wav_probe())
            .with_probe(by_extension)
            .with_measure(|p, _| {
                if name_has(p, "fail") {
                    Err(EngineError::Failed {
                        code: Some(1),
                        stderr_tail: "Invalid data found when processing input".into(),
                    })
                } else if name_has(p, "doneverified") {
                    // Peak-limited, so the MP3 output is verified; the fake
                    // "measures" the output as off-plan, so it is corrected.
                    Ok(measurement(-20.0, -3.0))
                } else {
                    Ok(measurement(-20.0, -10.0))
                }
            });
        let engine = Arc::new(Tracked::new(fake).with_delay(move |p| {
            // A few milliseconds, varying between runs and files.
            let h = p.to_string_lossy().len() + run;
            Duration::from_micros((h % 4) as u64 * 700)
        }));
        let snapshot = Arc::new(Settings {
            on_conflict: Conflict::Skip,
            ..Settings::default()
        });
        let (q, mut rx) = start(engine.clone(), 4);
        let q = Arc::new(q);
        let added = q.add(paths, snapshot);
        assert_eq!(added.accepted.len(), 40);
        let ids = added.accepted.clone();

        // Rows 36.. are still waiting (4 workers, 40 jobs).
        for (i, &id) in ids.iter().enumerate() {
            if plans[i] == Plan::CancelWaiting {
                q.cancel(id);
            }
        }
        // Other rows are cancelled from another thread while the batch runs.
        let racing: Vec<JobId> = ids
            .iter()
            .zip(&plans)
            .filter(|(_, p)| **p == Plan::CancelRacing)
            .map(|(id, _)| *id)
            .collect();
        let canceller = {
            let q = Arc::clone(&q);
            std::thread::spawn(move || {
                for (k, id) in racing.into_iter().enumerate() {
                    std::thread::sleep(Duration::from_micros(
                        ((run * 7 + k * 13) % 9) as u64 * 500,
                    ));
                    q.cancel(id);
                }
            })
        };

        let mut m = Model::default();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(60)).await;
        canceller.join().unwrap();
        // Late cancels of finished rows change nothing.
        assert_quiet(&mut rx, Duration::from_millis(5)).await;

        assert_eq!(m.batch_finished, 1, "run {run}");
        assert_eq!(m.engine_broken, 0);
        assert!(m.peak_active <= 4);
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                m.terminals.get(id),
                Some(&1),
                "run {run}: job {i} terminal count"
            );
            let got = m.state(*id).unwrap();
            let ok = match plans[i] {
                Plan::Done | Plan::DoneVerified => got == Row::Finished(JobState::Done),
                Plan::Fail => got == Row::Finished(JobState::Failed),
                Plan::Skip => got == Row::Finished(JobState::Skipped),
                Plan::CancelWaiting => got == Row::Finished(JobState::Cancelled),
                Plan::CancelRacing => {
                    matches!(got, Row::Finished(JobState::Cancelled | JobState::Done))
                }
            };
            assert!(ok, "run {run}: job {i} ({:?}) ended {got:?}", plans[i]);
            if plans[i] == Plan::CancelWaiting {
                assert_eq!(
                    m.starts.get(id),
                    None,
                    "a cancelled waiting job never starts"
                );
            }
        }
        assert!(m.verifying >= 7, "verified MP3s report Verifying");
        assert!(engine.peak() <= 4);
        assert_eq!(q.summary(), m.summary());
        assert!(
            partials(dir.path()).is_empty(),
            "run {run}: partial files left"
        );
    }

    /// 40 jobs of mixed outcomes, 200 times (`LOUDNORM_QUEUE_RUNS` overrides
    /// the count, for the slower ThreadSanitizer build).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn event_order_holds_for_mixed_outcomes_200_runs() {
        let runs: usize = std::env::var("LOUDNORM_QUEUE_RUNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(200);
        for run in 0..runs {
            mixed_batch(run).await;
        }
    }

    // ---- drop-time checks and duplicates (§4.4) ----

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejects_folders_and_non_audio_with_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("album.wav");
        std::fs::create_dir(&folder).unwrap();
        let plain_folder = dir.path().join("album");
        std::fs::create_dir(&plain_folder).unwrap();
        let text = touch(dir.path(), "notes.txt");
        let no_ext = touch(dir.path(), "README");
        let missing = dir.path().join("gone.wav");
        let good = touch(dir.path(), "song.WAV");

        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        let (q, mut rx) = start(engine, 2);
        let added = q.add(
            vec![
                folder.clone(),
                plain_folder.clone(),
                text.clone(),
                no_ext.clone(),
                missing.clone(),
                good,
            ],
            held(),
        );
        let reasons: Vec<_> = added
            .rejected
            .iter()
            .map(|r| (r.path.clone(), r.reason))
            .collect();
        assert_eq!(
            reasons,
            vec![
                (folder, RejectReason::Folder),
                (plain_folder, RejectReason::Folder),
                (text, RejectReason::NotAudio),
                (no_ext, RejectReason::NotAudio),
                (missing, RejectReason::NotFound),
            ]
        );
        for r in &added.rejected {
            assert!(!r.reason.message().is_empty());
        }
        assert_eq!(added.accepted.len(), 1, "only the audio file is queued");
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |e, _| {
            matches!(e, Event::Summary(_))
        })
        .await;
        assert_eq!(m.summary().total, 1);
        assert_quiet(&mut rx, Duration::from_millis(50)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_file_twice_is_queued_once_and_highlighted() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let file = touch(dir.path(), "a.wav");
        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        let (q, mut rx) = start(engine.clone(), 2);

        let mut spellings = vec![
            file.clone(),
            dir.path().join(".").join("a.wav"),
            sub.join("..").join("a.wav"),
        ];
        #[cfg(unix)]
        {
            let link = dir.path().join("link to a.wav");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            spellings.push(link);
        }
        if cfg!(any(windows, target_os = "macos")) {
            // These file systems ignore case.
            spellings.push(dir.path().join("A.WAV"));
        }
        let n = spellings.len();

        // Within one drop and across drops.
        let first = q.add(spellings.clone(), held());
        assert_eq!(first.accepted.len(), 1);
        let id = first.accepted[0];
        assert_eq!(first.duplicates, vec![id; n - 1]);
        let second = q.add(spellings, held());
        assert_eq!(
            second,
            AddResult {
                duplicates: vec![id; n],
                ..AddResult::default()
            }
        );
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |_, m| {
            m.highlights.len() == 2 * n - 1
        })
        .await;
        assert_eq!(m.highlights, vec![id; 2 * n - 1]);
        assert_eq!(m.summary().total, 1);

        // Still a duplicate once it is done, until it is cleared.
        q.start();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(10)).await;
        assert_eq!(q.add(vec![file.clone()], held()).duplicates, vec![id]);
        q.clear_completed();
        let again = q.add(vec![file], held());
        assert_eq!(again.accepted.len(), 1, "queued again after clear");
        assert_ne!(again.accepted[0], id);
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |e, _| {
            matches!(e, Event::Queued { .. })
        })
        .await;
        assert_eq!(m.summary().total, 1);
    }

    // ---- cancellation (decision 5) ----

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancel_all_with_40_slow_jobs_cancels_every_job_within_1s() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(
            Tracked::new(FakeEngine::ok(wav_probe())).with_delay(slow(Duration::from_secs(60))),
        );
        let (q, mut rx) = start(engine.clone(), 4);
        let ids = q.add(files(dir.path(), 40, "slow"), settings()).accepted;
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(10), |_, m| {
            m.summary().active == 4
        })
        .await;
        // Let the four running jobs get into the engine.
        tokio::time::sleep(Duration::from_millis(50)).await;

        let t0 = Instant::now();
        q.cancel_all();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |_, m| {
            m.finished(&ids)
        })
        .await;
        let took = t0.elapsed();
        assert!(took < Duration::from_secs(1), "cancel_all took {took:?}");
        assert_eq!(m.summary().cancelled, 40);
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |e, _| {
            matches!(e, Event::BatchFinished { .. })
        })
        .await;
        assert_eq!(m.batch_finished, 1);
        assert!(partials(dir.path()).is_empty());
        assert_quiet(&mut rx, Duration::from_millis(50)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_one_waiting_and_one_running_job() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(
            Tracked::new(FakeEngine::ok(wav_probe())).with_delay(slow(Duration::from_secs(60))),
        );
        let (q, mut rx) = start(engine.clone(), 1);
        let ids = q.add(files(dir.path(), 2, "c"), settings()).accepted;
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |e, _| {
            matches!(e, Event::Measuring { .. })
        })
        .await;
        // The waiting one is cancelled at once, before cancel returns.
        q.cancel(ids[1]);
        assert_eq!(q.state(ids[1]), Some(JobState::Cancelled));
        // The running one is cancelled once the pipeline has cleaned up.
        q.cancel(ids[0]);
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert_eq!(m.summary().cancelled, 2);
        assert_eq!(m.starts.get(&ids[1]), None);
        assert!(partials(dir.path()).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_cancels_everything_and_waits_for_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(
            Tracked::new(FakeEngine::ok(wav_probe())).with_delay(slow(Duration::from_secs(60))),
        );
        let (q, mut rx) = start(engine.clone(), 2);
        let ids = q.add(files(dir.path(), 6, "s"), settings()).accepted;
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |_, m| {
            m.summary().active == 2
        })
        .await;
        assert!(q.close(Duration::from_secs(5)).await, "cleaned up in time");
        // Closed: nothing new is accepted.
        let late = q.add(vec![touch(dir.path(), "late.wav")], settings());
        assert_eq!(late.rejected[0].reason, RejectReason::ShuttingDown);
        q.retry(ids[0]);
        q.shutdown(Duration::from_secs(1)).await;
        // The queue is gone: the channel ends once the jobs have reported.
        while let Some(e) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("the channel ends")
        {
            m.apply(&e);
        }
        assert_eq!(m.batch_finished, 1);
        assert!(m.finished(&ids));
        assert_eq!(m.summary().cancelled, 6);
        assert!(partials(dir.path()).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_queue_cancels_running_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(
            Tracked::new(FakeEngine::ok(wav_probe())).with_delay(slow(Duration::from_secs(60))),
        );
        let (q, mut rx) = start(engine.clone(), 2);
        let ids = q.add(files(dir.path(), 3, "d"), settings()).accepted;
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |_, m| {
            m.summary().active == 2
        })
        .await;
        drop(q);
        let mut rest = Vec::new();
        while let Some(e) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("the channel ends once the jobs are cleaned up")
        {
            m.apply(&e);
            rest.push(e);
        }
        assert_eq!(m.state(ids[0]), Some(Row::Finished(JobState::Cancelled)));
        assert_eq!(m.state(ids[1]), Some(Row::Finished(JobState::Cancelled)));
        assert!(partials(dir.path()).is_empty());
    }

    // ---- retry and start-on-drop (decision 9) ----

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retry_uses_the_original_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let input = touch(dir.path(), "take.wav");
        // The first measure fails; later ones work.
        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe()).with_measure(
            |_, n| {
                if n == 0 {
                    Err(EngineError::Failed {
                        code: Some(1),
                        stderr_tail: "boom".into(),
                    })
                } else {
                    Ok(measurement(-20.0, -10.0))
                }
            },
        )));
        let (q, mut rx) = start(engine, 2);
        let at_drop = Settings {
            naming: Naming::Suffix("_first".into()),
            ..Settings::default()
        };
        let id = q.add(vec![input.clone()], Arc::new(at_drop)).accepted[0];
        let mut m = Model::default();
        let ev = until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert!(
            ev.iter()
                .any(|e| matches!(e, Event::Failed { id: i, .. } if *i == id))
        );
        // Retry only applies to failed or cancelled rows.
        q.start();

        // The user changes the settings after the drop; a later drop uses
        // the new ones...
        let changed = Arc::new(Settings {
            naming: Naming::Suffix("_second".into()),
            target: loudnorm_core::settings::Target::Broadcast,
            start_on_drop: false,
            ..Settings::default()
        });
        let later = q
            .add(vec![touch(dir.path(), "later.wav")], changed)
            .accepted[0];
        // ...and the retry still uses the drop-time snapshot.
        q.retry(id);
        let mut ev = until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        q.start();
        ev.extend(until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await);
        let later_out = ev.iter().find_map(|e| match e {
            Event::Done {
                id: i,
                output,
                after_lufs,
                ..
            } if *i == later => Some((output.clone(), *after_lufs)),
            _ => None,
        });
        let later_out = later_out.expect("the later drop is done");
        assert_eq!(later_out.0, dir.path().join("later_second.wav"));
        assert!((later_out.1 - -23.0).abs() < 0.01);
        let output = ev
            .iter()
            .find_map(|e| match e {
                Event::Done {
                    id: i,
                    output,
                    after_lufs,
                    ..
                } if *i == id => Some((output.clone(), *after_lufs)),
                _ => None,
            })
            .expect("the retry is done");
        assert_eq!(output.0, dir.path().join("take_first.wav"));
        assert!(
            (output.1 - -14.0).abs() < 0.01,
            "streaming target, not broadcast"
        );
        assert_eq!(m.starts.get(&id), Some(&2));
        assert_eq!(m.terminals.get(&id), Some(&2), "one terminal per run");

        // A done row is not retried.
        q.retry(id);
        q.retry(later);
        assert_quiet(&mut rx, Duration::from_millis(50)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_rows_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        let (q, mut rx) = start(engine, 2);
        let id = q.add(files(dir.path(), 1, "r"), held()).accepted[0];
        q.cancel(id);
        q.retry(id);
        let mut m = Model::default();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert_eq!(m.state(id), Some(Row::Finished(JobState::Done)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_on_drop_off_keeps_jobs_waiting_until_start() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        let (q, mut rx) = start(engine.clone(), 2);
        let ids = q.add(files(dir.path(), 3, "w"), held()).accepted;
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |e, _| {
            matches!(e, Event::Summary(_))
        })
        .await;
        assert_quiet(&mut rx, Duration::from_millis(200)).await;
        assert_eq!(engine.calls(), 0, "nothing ran");
        assert_eq!(m.summary().waiting, 3);
        for id in &ids {
            assert_eq!(q.state(*id), Some(JobState::Waiting));
        }
        // A later drop with start-on-drop on starts only itself.
        let now = q.add(files(dir.path(), 1, "now"), settings()).accepted;
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert_eq!(m.state(now[0]), Some(Row::Finished(JobState::Done)));
        assert_eq!(m.summary().waiting, 3);

        q.start();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert_eq!(m.summary().done, 4);
    }

    // ---- failures and the broken engine ----

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_job_does_not_stop_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeEngine::ok(wav_probe()).with_measure(|p, _| {
            if name_has(p, "bad") {
                Err(EngineError::Failed {
                    code: Some(1),
                    stderr_tail: "Invalid data found when processing input".into(),
                })
            } else {
                Ok(measurement(-20.0, -10.0))
            }
        });
        let engine = Arc::new(Tracked::new(fake));
        let (q, mut rx) = start(engine, 1);
        let mut paths = files(dir.path(), 2, "good");
        paths.insert(1, touch(dir.path(), "bad.wav"));
        let ids = q.add(paths, settings()).accepted;
        let mut m = Model::default();
        let ev = until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert_eq!(m.summary().done, 2);
        assert_eq!(m.summary().failed, 1);
        let kind = ev.iter().find_map(|e| match e {
            Event::Failed { id, kind, detail } if *id == ids[1] => {
                assert!(!detail.is_empty());
                Some(*kind)
            }
            _ => None,
        });
        assert_eq!(kind, Some(FailureKind::Unreadable));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn engine_broken_is_sent_once_and_stops_new_jobs() {
        let dir = tempfile::tempdir().unwrap();
        // The engine binary is gone: every probe fails to start it.
        let fake = FakeEngine::ok(wav_probe())
            .with_probe(|_| Err(EngineError::Spawn(std::io::ErrorKind::NotFound.into())));
        let engine = Arc::new(Tracked::new(fake).with_delay(slow(Duration::from_millis(5))));
        let (q, mut rx) = start(engine.clone(), 2);
        let ids = q.add(files(dir.path(), 6, "b"), settings()).accepted;
        let mut m = Model::default();
        // The two running jobs fail.
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |e, m| {
            matches!(e, Event::Summary(_)) && m.summary().failed == 2
        })
        .await;
        assert_eq!(m.engine_broken, 1, "sent once");
        // The rest stay waiting, and the batch is not "finished": no
        // BatchFinished while the broken engine holds rows back.
        assert_eq!(m.summary().waiting, 4);
        assert_quiet(&mut rx, Duration::from_millis(200)).await;
        assert_eq!(m.batch_finished, 0);
        let probes = engine.probed.lock().unwrap().len();
        assert_eq!(probes, 2);

        // Nothing new starts: not later drops, not start(); retry is
        // refused outright (no Queued row that would wait forever).
        q.add(files(dir.path(), 2, "later"), settings());
        assert!(!q.retry(ids[0]), "retry refused while broken");
        assert_eq!(q.state(ids[0]), Some(JobState::Failed));
        q.start();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |e, m| {
            matches!(e, Event::Summary(_)) && m.summary().waiting == 6
        })
        .await;
        assert_quiet(&mut rx, Duration::from_millis(200)).await;
        assert_eq!(engine.probed.lock().unwrap().len(), 2);
        assert_eq!(m.engine_broken, 1);
        assert_eq!(m.batch_finished, 0);

        // The app can cancel the held rows; then the batch is over.
        q.cancel_all();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert_eq!(m.summary().waiting, 0);
        assert_eq!(m.summary().cancelled, 6);
        assert_eq!(m.batch_finished, 1);
    }

    // ---- unread events and protected inputs ----

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_unread_event_channel_never_blocks_workers() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        let (q, mut rx) = start(engine, 4);
        q.add(files(dir.path(), 40, "u"), settings());
        // Nobody reads the events while the whole batch runs.
        let deadline = Instant::now() + Duration::from_secs(20);
        while q.summary().done < 40 {
            assert!(Instant::now() < deadline, "stuck at {:?}", q.summary());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut m = Model::default();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(1)).await;
        assert_eq!(m.summary().done, 40);
    }

    /// D-38: an output never lands on another input of the batch, until the
    /// batch is cleared.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queued_inputs_are_protected_until_the_batch_is_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let a = touch(dir.path(), "a.wav");
        let a_norm = dir.path().join("a_normalized.wav");
        std::fs::write(&a_norm, b"ORIGINAL").unwrap();
        let overwrite = Arc::new(Settings {
            on_conflict: Conflict::Overwrite,
            ..Settings::default()
        });
        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        let (q, mut rx) = start(engine, 1);
        // `a_normalized.wav` is dropped too, and processed after `a.wav`.
        let ids = q
            .add(vec![a.clone(), a_norm.clone()], overwrite.clone())
            .accepted;
        let mut m = Model::default();
        let ev = until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert_eq!(m.summary().done, 2);
        let out_a = ev
            .iter()
            .find_map(|e| match e {
                Event::Done { id, output, .. } if *id == ids[0] => Some(output.clone()),
                _ => None,
            })
            .unwrap();
        assert_ne!(out_a, a_norm, "a.wav's output went elsewhere");
        assert_eq!(std::fs::read(&a_norm).unwrap(), b"ORIGINAL");

        // After clearing, the batch is over: the name is free for the
        // overwrite policy again.
        q.clear_completed();
        let again = q.add(vec![a], overwrite).accepted;
        let ev = until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        let out = ev
            .iter()
            .find_map(|e| match e {
                Event::Done { id, output, .. } if *id == again[0] => Some(output.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(out, a_norm);
    }

    /// D-38 for a later drop: `a.wav` is running and has already picked
    /// `a_normalized.wav` (overwrite policy, the name exists) when
    /// `a_normalized.wav` itself is dropped. At finalize the name is now a
    /// protected input, so `a.wav`'s output goes to `a_normalized (2).wav`
    /// and the second original stays byte-identical.
    async fn later_drop_is_protected_from_a_running_job(phase: &str) {
        let dir = tempfile::tempdir().unwrap();
        let a = touch(dir.path(), "a.wav");
        let a_norm = dir.path().join("a_normalized.wav");
        let original = b"THE SECOND ORIGINAL".to_vec();
        std::fs::write(&a_norm, &original).unwrap();
        let (measure, normalize) = if phase == "measure" {
            (Duration::from_millis(300), Duration::ZERO)
        } else {
            (Duration::ZERO, Duration::from_millis(300))
        };
        let engine = Arc::new(
            Tracked::new(FakeEngine::ok(wav_probe())).with_phase_delays(measure, normalize),
        );
        let overwrite = Arc::new(Settings {
            on_conflict: Conflict::Overwrite,
            ..Settings::default()
        });
        let (q, mut rx) = start(engine, 2);
        let first = q.add(vec![a], overwrite.clone()).accepted[0];
        let mut m = Model::default();
        recv_until(
            &mut rx,
            &mut m,
            Duration::from_secs(5),
            |e, _| match phase {
                "measure" => matches!(e, Event::Measuring { .. }),
                _ => matches!(e, Event::Normalizing { .. }),
            },
        )
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(q.state(first), Some(JobState::Running), "still in {phase}");
        let second = q.add(vec![a_norm.clone()], overwrite).accepted[0];
        let ev = until_batch_finished(&mut rx, &mut m, Duration::from_secs(10)).await;
        let out = |id| {
            ev.iter()
                .find_map(|e| match e {
                    Event::Done { id: i, output, .. } if *i == id => Some(output.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("job {id} done: {ev:#?}"))
        };
        assert_eq!(out(first), dir.path().join("a_normalized (2).wav"));
        assert_eq!(out(second), dir.path().join("a_normalized_normalized.wav"));
        assert_eq!(
            std::fs::read(&a_norm).unwrap(),
            original,
            "second original intact"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_dropped_while_another_is_measuring_is_never_overwritten() {
        later_drop_is_protected_from_a_running_job("measure").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_dropped_while_another_is_normalizing_is_never_overwritten() {
        later_drop_is_protected_from_a_running_job("normalize").await;
    }

    /// The batch is released only when nothing is active or waiting: a
    /// clear while another job runs keeps the finished outputs reserved.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clearing_while_a_job_runs_keeps_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        let a = touch(dir.path(), "a.wav");
        let slow_file = touch(dir.path(), "slow.wav");
        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())).with_delay(|p| {
            if name_has(p, "slow") {
                Duration::from_secs(60)
            } else {
                Duration::ZERO
            }
        }));
        let overwrite = Arc::new(Settings {
            on_conflict: Conflict::Overwrite,
            ..Settings::default()
        });
        let (q, mut rx) = start(engine, 2);
        let ids = q
            .add(vec![a.clone(), slow_file], overwrite.clone())
            .accepted;
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(5), |_, m| {
            m.state(ids[0]) == Some(Row::Finished(JobState::Done))
        })
        .await;
        assert_eq!(q.state(ids[1]), Some(JobState::Running));
        // Clears a.wav's row, but slow.wav still runs: the batch goes on,
        // so a_normalized.wav stays reserved and a new a.wav gets (2).
        q.clear_completed();
        let again = q.add(vec![a], overwrite).accepted[0];
        let ev = recv_until(&mut rx, &mut m, Duration::from_secs(5), |_, m| {
            m.state(again) == Some(Row::Finished(JobState::Done))
        })
        .await;
        let out = ev.iter().find_map(|e| match e {
            Event::Done { id, output, .. } if *id == again => Some(output.clone()),
            _ => None,
        });
        assert_eq!(out, Some(dir.path().join("a_normalized (2).wav")));
        q.cancel_all();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
    }

    /// A FIFO named like audio is rejected at drop time, and the pipeline's
    /// preflight refuses it without opening it (which would block).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fifo_is_rejected_and_never_opened() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe.wav");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        let (q, _rx) = start(engine.clone(), 2);
        let added = q.add(vec![fifo.clone()], settings());
        assert!(added.accepted.is_empty());
        assert_eq!(added.rejected[0].reason, RejectReason::NotAFile);

        // The pipeline itself (a FIFO that appeared after the drop), on its
        // own thread: a blocking open() would not be interrupted by a
        // timeout on this one.
        let (tx, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let ctx = PipelineCtx::without_journal();
            let out = rt.block_on(super::common::pipe::run(
                engine,
                &ctx,
                &fifo,
                Settings::default(),
            ));
            let _ = tx.send(out.0);
        });
        let outcome = done
            .recv_timeout(Duration::from_secs(5))
            .expect("preflight must not block on a FIFO");
        match outcome {
            FileOutcome::Failed(f) => assert_eq!(f.kind, FailureKind::Unreadable),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    /// Decision 8: if the instance lock cannot be taken (an odd data dir),
    /// the app still runs, without a crash journal.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn without_the_lock_the_queue_runs_without_a_journal() {
        let dir = tempfile::tempdir().unwrap();
        // The "data dir" is under a regular file: it cannot be created.
        let blocker = touch(dir.path(), "not a dir");
        let err = loudnorm_core::instance::acquire(&blocker.join("data")).unwrap_err();
        assert!(matches!(
            err,
            loudnorm_core::instance::InstanceError::Io { .. }
        ));

        let engine = Arc::new(Tracked::new(FakeEngine::ok(wav_probe())));
        let (q, mut rx) = Queue::with_config(
            engine,
            QueueConfig {
                journal: None,
                ..QueueConfig::default()
            },
        );
        let id = q.add(files(dir.path(), 1, "j"), settings()).accepted[0];
        let mut m = Model::default();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(5)).await;
        assert_eq!(m.state(id), Some(Row::Finished(JobState::Done)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn calls_from_many_threads_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(
            Tracked::new(FakeEngine::ok(wav_probe())).with_delay(slow(Duration::from_millis(1))),
        );
        let (q, mut rx) = start(engine.clone(), 3);
        let q = Arc::new(q);
        let mut threads = Vec::new();
        for t in 0..8 {
            let q = Arc::clone(&q);
            let paths = files(dir.path(), 10, &format!("t{t}-"));
            threads.push(std::thread::spawn(move || {
                // Each thread drops its files twice, and pokes at the queue.
                let first = q.add(paths.clone(), Arc::new(Settings::default()));
                let second = q.add(paths, Arc::new(Settings::default()));
                assert_eq!(second.duplicates.len(), 10);
                for id in first.accepted.iter().step_by(3) {
                    q.cancel(*id);
                    q.retry(*id);
                }
                let _ = q.summary();
                first.accepted
            }));
        }
        let ids: Vec<JobId> = threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect();
        assert_eq!(ids.len(), 80);
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(30), |_, m| {
            m.finished(&ids) && m.summary().total == 80
        })
        .await;
        assert!(engine.peak() <= 3);
        assert_eq!(m.summary().done + m.summary().cancelled, 80);
    }
}

mod real {
    //! The queue on the pinned engine.

    use loudnorm_core::engine::FfmpegEngine;
    use loudnorm_core::errors::FailureKind;
    use loudnorm_core::queue::{Queue, QueueConfig};
    use loudnorm_core::settings::Settings;

    use super::common::pipe::{partials, remeasure};
    use super::common::{self, fixtures, ok, procs};
    use super::model::Model;
    use super::*;

    fn paths() -> Option<(PathBuf, PathBuf)> {
        common::engine_paths()
    }

    /// Six small files of mixed formats, one corrupt, default settings: five
    /// come out at the target, one fails "Can't read this file".
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn smoke_six_mixed_files_one_corrupt() {
        let Some((ffmpeg, ffprobe)) = paths() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut inputs = Vec::new();
        for (name, args, _) in fixtures::PINK_FORMATS.iter().take(5) {
            let p = dir.path().join(name);
            ok(fixtures::pink_noise(&ffmpeg, &p, fixtures::PINK_SECS, args));
            inputs.push(p);
        }
        let corrupt = dir.path().join("corrupt.m4a");
        ok(fixtures::truncated(&ffmpeg, &corrupt));
        inputs.insert(2, corrupt.clone());

        let engine = Arc::new(FfmpegEngine::new(&ffmpeg, &ffprobe));
        let (q, mut rx) = Queue::with_config(engine.clone(), QueueConfig::default());
        let added = q.add(inputs.clone(), Arc::new(Settings::default()));
        assert_eq!(added.accepted.len(), 6);
        let mut m = Model::default();
        let ev = until_batch_finished(&mut rx, &mut m, Duration::from_secs(120)).await;
        assert_eq!(m.batch_finished, 1);
        assert_eq!(m.summary().done, 5, "{ev:#?}");
        assert_eq!(m.summary().failed, 1);

        for e in &ev {
            match e {
                Event::Done {
                    output, after_lufs, ..
                } => {
                    assert!(output.is_file());
                    let got = remeasure(&*engine, output).await;
                    assert!(
                        (got.input_i - -14.0).abs() <= 0.5,
                        "{}: {} LUFS (reported {after_lufs})",
                        output.display(),
                        got.input_i
                    );
                    assert!(got.input_tp <= -1.0 + 0.1, "{}", output.display());
                }
                Event::Failed { id, kind, .. } => {
                    assert_eq!(*id, added.accepted[2], "the corrupt file");
                    assert_eq!(*kind, FailureKind::Unreadable);
                    assert_eq!(kind.message(), "Can't read this file");
                }
                _ => {}
            }
        }
        // Originals untouched, no partial files.
        for p in &inputs {
            assert!(p.is_file());
        }
        assert!(partials(dir.path()).is_empty());
    }

    /// Cancelling six files (four running, two waiting) leaves no partial
    /// files and no ffmpeg.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancelling_six_running_files_leaves_nothing_behind() {
        let Some((ffmpeg, ffprobe)) = paths() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("long source.flac");
        ok(fixtures::long_tone(&ffmpeg, &src, 30.0 * 60.0));
        let mut inputs = Vec::new();
        for i in 0..6 {
            // Distinct files to the queue, without six copies on disk.
            let p = dir.path().join(format!("long {i}.flac"));
            std::fs::hard_link(&src, &p).unwrap();
            inputs.push(p);
        }
        let engine = Arc::new(FfmpegEngine::new(&ffmpeg, &ffprobe));
        let (q, mut rx) = Queue::with_config(
            engine,
            QueueConfig {
                // Clamped to MAX_WORKERS (decision 4): four run, two wait.
                workers: 6,
                journal: None,
            },
        );
        assert_eq!(q.workers(), loudnorm_core::queue::MAX_WORKERS);
        let ids = q.add(inputs, Arc::new(Settings::default())).accepted;
        assert_eq!(ids.len(), 6);
        let mut m = Model::default();
        recv_until(&mut rx, &mut m, Duration::from_secs(30), |_, m| {
            m.summary().active == 4
        })
        .await;
        // Wait until the engine processes are running.
        let marker = dir.path().to_string_lossy().into_owned();
        assert!(
            procs::find_by_arg(&marker, Duration::from_secs(30)).is_some(),
            "ffmpeg is running"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;

        let t0 = Instant::now();
        q.cancel_all();
        until_batch_finished(&mut rx, &mut m, Duration::from_secs(10)).await;
        let took = t0.elapsed();
        assert_eq!(m.summary().cancelled, 6, "all six cancelled");
        assert!(took < Duration::from_secs(3), "cancel took {took:?}");
        assert!(partials(dir.path()).is_empty(), "no partial files");
        assert_eq!(
            procs::find_by_arg(&marker, Duration::from_millis(300)),
            None,
            "no ffmpeg left"
        );
    }

    /// D-38 with the real engine: `a_normalized.flac` (an original) is
    /// dropped while `a.flac`, which picked that name under the overwrite
    /// policy, is measuring or normalizing.
    async fn later_drop_is_protected(phase: &str) {
        let Some((ffmpeg, ffprobe)) = paths() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.flac");
        ok(fixtures::long_tone(&ffmpeg, &a, 10.0 * 60.0));
        let a_norm = dir.path().join("a_normalized.flac");
        ok(fixtures::pink_noise(
            &ffmpeg,
            &a_norm,
            fixtures::PINK_SECS,
            &["-c:a", "flac"],
        ));
        let original = std::fs::read(&a_norm).unwrap();

        let engine = Arc::new(FfmpegEngine::new(&ffmpeg, &ffprobe));
        let (q, mut rx) = Queue::with_config(engine, QueueConfig::default());
        let overwrite = Arc::new(Settings {
            on_conflict: loudnorm_core::settings::Conflict::Overwrite,
            ..Settings::default()
        });
        let first = q.add(vec![a], overwrite.clone()).accepted[0];
        let mut m = Model::default();
        recv_until(
            &mut rx,
            &mut m,
            Duration::from_secs(60),
            |e, _| match phase {
                "measure" => matches!(e, Event::Measuring { .. }),
                _ => matches!(e, Event::Normalizing { percent, .. } if *percent > 0.0),
            },
        )
        .await;
        if phase == "measure" {
            // Let ffmpeg get into the measure pass.
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        assert_eq!(
            q.state(first),
            Some(loudnorm_core::queue::JobState::Running),
            "still in {phase}"
        );
        let second = q.add(vec![a_norm.clone()], overwrite).accepted[0];
        let ev = until_batch_finished(&mut rx, &mut m, Duration::from_secs(300)).await;
        let out = |id| {
            ev.iter()
                .find_map(|e| match e {
                    Event::Done { id: i, output, .. } if *i == id => Some(output.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("job {id} done: {ev:#?}"))
        };
        assert_eq!(out(first), dir.path().join("a_normalized (2).flac"));
        assert_eq!(out(second), dir.path().join("a_normalized_normalized.flac"));
        assert_eq!(
            std::fs::read(&a_norm).unwrap(),
            original,
            "the second original is byte-identical"
        );
        assert!(partials(dir.path()).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_file_dropped_while_another_is_measuring_is_never_overwritten() {
        later_drop_is_protected("measure").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_file_dropped_while_another_is_normalizing_is_never_overwritten() {
        later_drop_is_protected("normalize").await;
    }
}

mod instance {
    //! The single-instance lock, across processes.

    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, Command, Stdio};

    use loudnorm_core::instance::{self, InstanceError, LOCK_FILE_NAME};

    use super::*;

    const DIR_ENV: &str = "LOUDNORM_TEST_LOCK_DIR";
    const MODE_ENV: &str = "LOUDNORM_TEST_LOCK_MODE";

    /// Not a real test: the other app instance. Does nothing unless the
    /// environment variables are set. Takes the lock, says so, then either
    /// waits to be killed or exits when stdin closes.
    #[test]
    fn lock_holder() {
        let Some(dir) = std::env::var_os(DIR_ENV) else {
            return;
        };
        let lock = instance::acquire(Path::new(&dir)).expect("the first instance gets the lock");
        println!("LOCKED");
        std::io::stdout().flush().unwrap();
        if std::env::var(MODE_ENV).as_deref() == Ok("exit-on-eof") {
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            drop(lock);
            return;
        }
        std::thread::sleep(Duration::from_secs(120));
        panic!("the holder should have been killed");
    }

    fn spawn_holder(dir: &Path, mode: &str) -> Child {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "instance::lock_holder",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(DIR_ENV, dir)
            .env(MODE_ENV, mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let mut lines = BufReader::new(out).lines();
        loop {
            match lines.next() {
                // libtest may print "test name ... " first, on the same line.
                Some(Ok(l)) if l.trim_end().ends_with("LOCKED") => break,
                Some(Ok(_)) => {}
                other => panic!("the holder did not take the lock: {other:?}"),
            }
        }
        // Keep draining its output so it never blocks on a full pipe.
        std::thread::spawn(move || for _ in lines {});
        child
    }

    fn assert_already_running(dir: &Path) {
        match instance::acquire(dir) {
            Err(InstanceError::AlreadyRunning { path }) => {
                assert_eq!(path, dir.join(LOCK_FILE_NAME));
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }
    }

    #[test]
    fn a_second_instance_is_refused_until_the_first_is_killed() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path().join("app data");
        let mut holder = spawn_holder(&dir, "hold");
        assert_already_running(&dir);
        assert_already_running(&dir);
        holder.kill().unwrap();
        holder.wait().unwrap();
        // The OS released the dead process's lock.
        let lock = instance::acquire(&dir).expect("free after a kill");
        assert!(lock.path().is_file());
    }

    #[test]
    fn a_second_instance_gets_the_lock_after_the_first_exits() {
        let data = tempfile::tempdir().unwrap();
        let mut holder = spawn_holder(data.path(), "exit-on-eof");
        assert_already_running(data.path());
        drop(holder.stdin.take());
        let status = holder.wait().unwrap();
        assert!(status.success());
        let lock = instance::acquire(data.path()).expect("free after an exit");
        // Within one process too: a second acquire is refused while held,
        // and allowed once the lock is dropped.
        assert_already_running(data.path());
        drop(lock);
        instance::acquire(data.path()).expect("free after drop");
    }

    #[test]
    fn recover_sweeps_then_opens_the_journal() {
        let data = tempfile::tempdir().unwrap();
        let lock = instance::acquire(data.path()).unwrap();
        let journal_path = data.path().join(loudnorm_core::journal::FILE_NAME);
        // A previous run left a temp file listed in its journal.
        let left = data.path().join(".song.loudnorm-7.partial.wav");
        std::fs::write(&left, b"partial").unwrap();
        {
            let old = loudnorm_core::journal::Journal::open(&lock, &journal_path);
            assert!(old.add_temp(&left));
        }
        let (report, journal) = lock.recover(&journal_path, Path::new("/no/such/ffmpeg"));
        assert_eq!(report.deleted.len(), 1, "{report:?}");
        assert!(!left.exists());
        assert!(
            journal.temp_files().is_empty(),
            "this run's journal starts empty"
        );
    }
}
