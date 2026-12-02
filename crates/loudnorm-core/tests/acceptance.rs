//! The handoff §7 acceptance checks, automated against the pinned engine
//! (P6). Every test is named after its §7 row (`a01_…` to `a10_…`) and
//! prints an `ACCEPTANCE` line with its numbers, which `docs/ACCEPTANCE.md`
//! links to. They run in CI on Linux, macOS and Windows; locally they skip
//! without the engine (`cargo xtask fetch-engine`).
//!
//! The 3-hour file (`a03_three_hour_file…`) is `#[ignore]`d in the normal
//! run (several minutes) and runs in its own CI job; a 10-minute version
//! runs everywhere.
//!
//! Rows that need the window (the reveal control, the real app's frame
//! latency, real drags) are covered by `app/scripts/linux-*-e2e.sh` and the
//! owner checklist; this file covers what the core decides.

mod common;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::{fixtures, ok, procs};
use loudnorm_core::engine::{
    Engine, EngineError, EngineInfo, FfmpegEngine, LoudnormParams, Measurement, NormalizeJob, Probe,
};
use loudnorm_core::errors::FailureKind;
use loudnorm_core::instance;
use loudnorm_core::journal;
use loudnorm_core::queue::{Event, JobId, Queue, QueueConfig, Summary};
use loudnorm_core::settings::{SaveLocation, Settings, SettingsStore};
use tokio::sync::mpsc;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_util::sync::CancellationToken;

// ---- helpers --------------------------------------------------------------------

fn engine() -> Option<Arc<FfmpegEngine>> {
    common::engine().map(Arc::new)
}

fn ffmpeg(e: &FfmpegEngine) -> &Path {
    e.ffmpeg()
}

fn defaults() -> Arc<Settings> {
    Arc::new(Settings::default())
}

/// Every event until the next `BatchFinished` (included), or a panic after
/// `timeout`.
async fn until_finished(rx: &mut UnboundedReceiver<Event>, timeout: Duration) -> Vec<Event> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Some(e)) => {
                let done = matches!(e, Event::BatchFinished { .. });
                seen.push(e);
                if done {
                    return seen;
                }
            }
            Ok(None) => panic!("event channel closed: {seen:#?}"),
            Err(_) => panic!("no BatchFinished within {timeout:?}: {seen:#?}"),
        }
    }
}

fn finished_summary(events: &[Event]) -> Summary {
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::BatchFinished { summary } => Some(*summary),
            _ => None,
        })
        .expect("BatchFinished")
}

fn done_output(events: &[Event], id: JobId) -> PathBuf {
    events
        .iter()
        .find_map(|e| match e {
            Event::Done { id: i, output, .. } if *i == id => Some(output.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Done for {id}: {events:#?}"))
}

fn failure(events: &[Event], id: JobId) -> (FailureKind, String) {
    events
        .iter()
        .find_map(|e| match e {
            Event::Failed {
                id: i,
                kind,
                detail,
            } if *i == id => Some((*kind, detail.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Failed for {id}: {events:#?}"))
}

/// Every `*.partial.*` file under `dir`, recursively.
fn partials(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().contains(".partial."))
            {
                found.push(p);
            }
        }
    }
    found
}

async fn remeasure(engine: &dyn Engine, path: &Path) -> Measurement {
    engine
        .measure(path, &common::STREAMING, &CancellationToken::new())
        .await
        .unwrap_or_else(|e| panic!("re-measuring {}: {e}", path.display()))
}

fn sha256(path: &Path) -> String {
    loudnorm_core::engine::exe::sha256_file(path).unwrap()
}

/// A pink-noise file of `secs` at `path`, in the format its extension
/// names.
fn pink(engine: &FfmpegEngine, path: &Path, secs: f64) {
    let ext = path.extension().unwrap().to_string_lossy().to_lowercase();
    let codec: &[&str] = match ext.as_str() {
        "wav" => &["-c:a", "pcm_s16le"],
        "flac" => &["-c:a", "flac"],
        "mp3" => &["-c:a", "libmp3lame", "-b:a", "192k"],
        "ogg" => &["-c:a", "libvorbis", "-b:a", "192k"],
        "m4a" => &["-c:a", "aac", "-b:a", "192k"],
        "opus" => &["-c:a", "libopus", "-b:a", "128k"],
        other => panic!("no codec for .{other}"),
    };
    ok(fixtures::pink_noise(ffmpeg(engine), path, secs, codec));
}

/// A long stereo 44.1 kHz tone as a 128 kbit/s MP3: quick to make, and its
/// re-encode (about 200× real time) is slow enough to watch the progress
/// and to cancel or kill mid-way.
fn long_mp3(engine: &FfmpegEngine, path: &Path, secs: f64) {
    let out = std::process::Command::new(ffmpeg(engine))
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!(
            "sine=frequency=440:sample_rate=44100:duration={secs}"
        ))
        .args([
            "-ac",
            "2",
            "-af",
            "volume=-12dB",
            "-c:a",
            "libmp3lame",
            "-b:a",
            "128k",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn queue(engine: Arc<dyn Engine>, workers: usize) -> (Arc<Queue>, UnboundedReceiver<Event>) {
    let (q, rx) = Queue::with_config(
        engine,
        QueueConfig {
            workers,
            journal: None,
        },
    );
    (Arc::new(q), rx)
}

/// Counts engine calls, to prove that a check stopped a job before any
/// processing.
struct Counting {
    inner: Arc<FfmpegEngine>,
    probes: AtomicUsize,
    measures: AtomicUsize,
    normalizes: AtomicUsize,
}

#[async_trait]
impl Engine for Counting {
    async fn probe(&self, input: &Path) -> Result<Probe, EngineError> {
        self.probes.fetch_add(1, Ordering::SeqCst);
        self.inner.probe(input).await
    }
    async fn measure(
        &self,
        input: &Path,
        p: &LoudnormParams,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError> {
        self.measures.fetch_add(1, Ordering::SeqCst);
        self.inner.measure(input, p, cancel).await
    }
    async fn normalize(
        &self,
        job: &NormalizeJob,
        progress: &mpsc::Sender<f32>,
        cancel: &CancellationToken,
    ) -> Result<Measurement, EngineError> {
        self.normalizes.fetch_add(1, Ordering::SeqCst);
        self.inner.normalize(job, progress, cancel).await
    }
    async fn self_check(&self) -> Result<EngineInfo, EngineError> {
        self.inner.self_check().await
    }
}

// ---- 1. one file, default settings ------------------------------------------------

/// §7: "Dropping one file with default settings produces a correctly
/// normalized copy next to the original, with the original untouched."
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a01_one_file_with_default_settings() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    for name in ["quiet tone.wav", "song.mp3", "take.flac"] {
        let input = dir.path().join(name);
        if name.ends_with(".wav") {
            ok(fixtures::ebu_tone(ffmpeg(&engine), &input, -33.0, 10.0));
        } else {
            pink(&engine, &input, 10.0);
        }
        let before = sha256(&input);
        let modified = std::fs::metadata(&input).unwrap().modified().unwrap();
        let (q, mut rx) = queue(engine.clone(), 2);
        let id = q.add(vec![input.clone()], defaults()).accepted[0];
        let events = until_finished(&mut rx, Duration::from_secs(120)).await;
        let output = done_output(&events, id);

        let stem = input.file_stem().unwrap().to_string_lossy();
        let ext = input.extension().unwrap().to_string_lossy();
        assert_eq!(
            output,
            dir.path().join(format!("{stem}_normalized.{ext}")),
            "next to the original, default suffix, same format"
        );
        let m = remeasure(&*engine, &output).await;
        assert!(
            (m.input_i + 14.0).abs() <= 0.5,
            "{name}: {} LUFS",
            m.input_i
        );
        assert!(m.input_tp <= -1.0 + 0.1, "{name}: {} dBTP", m.input_tp);
        assert_eq!(sha256(&input), before, "{name}: original unchanged");
        assert_eq!(
            std::fs::metadata(&input).unwrap().modified().unwrap(),
            modified
        );
        assert!(partials(dir.path()).is_empty());
        eprintln!(
            "ACCEPTANCE a01 {name}: output {:?} at {:.2} LUFS / {:.2} dBTP, original sha256 unchanged",
            output.file_name().unwrap(),
            m.input_i,
            m.input_tp
        );
    }
}

// ---- 2. forty files ---------------------------------------------------------------

/// What a stand-in UI thread saw while a batch ran.
struct UiStats {
    events: Vec<Event>,
    ticks: u64,
    /// The longest any queue call (or the event drain) took on it.
    max_call: Duration,
    /// The longest gap between two ticks (16 ms apart when nothing blocks).
    max_gap: Duration,
}

/// A plain thread that behaves like the UI thread: every 16 ms it drains
/// the event channel and asks the queue for its summary, timing both,
/// until `BatchFinished`. (`max_gap` includes the OS's scheduling of this
/// thread; `max_call` is the time spent in the queue.)
fn ui_thread(q: Arc<Queue>, mut rx: UnboundedReceiver<Event>) -> std::thread::JoinHandle<UiStats> {
    std::thread::spawn(move || {
        let mut stats = UiStats {
            events: Vec::new(),
            ticks: 0,
            max_call: Duration::ZERO,
            max_gap: Duration::ZERO,
        };
        let deadline = Instant::now() + Duration::from_secs(600);
        let mut last = Instant::now();
        loop {
            let t0 = Instant::now();
            stats.max_gap = stats.max_gap.max(t0 - last);
            last = t0;
            let mut finished = false;
            while let Ok(e) = rx.try_recv() {
                finished |= matches!(e, Event::BatchFinished { .. });
                stats.events.push(e);
            }
            let _ = q.summary();
            stats.max_call = stats.max_call.max(t0.elapsed());
            stats.ticks += 1;
            if finished || Instant::now() > deadline {
                return stats;
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    })
}

/// §7: "Dropping 40 files keeps the window responsive and ends with a
/// correct summary." The core's part: nothing the UI thread calls blocks
/// while 40 files run (the real app's frame latency is measured by the
/// Linux end-to-end scripts), and the summary is exact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a02_forty_files_keep_the_ui_thread_free_and_end_with_a_correct_summary() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src_wav = dir.path().join("src.wav");
    let src_mp3 = dir.path().join("src.mp3");
    pink(&engine, &src_wav, 4.0);
    pink(&engine, &src_mp3, 4.0);
    let mut inputs = Vec::new();
    for i in 0..40 {
        let (src, ext) = if i % 4 == 3 {
            (&src_mp3, "mp3")
        } else {
            (&src_wav, "wav")
        };
        let p = dir
            .path()
            .join(format!("とても長い日本語のファイル名 track {i:02}.{ext}"));
        std::fs::copy(src, &p).unwrap();
        inputs.push(p);
    }
    std::fs::remove_file(&src_wav).unwrap();
    std::fs::remove_file(&src_mp3).unwrap();

    let (q, rx) = queue(engine.clone(), loudnorm_core::queue::default_workers());
    let ui = ui_thread(Arc::clone(&q), rx);
    let t0 = Instant::now();
    // `add` runs off the UI thread in the app; time it anyway.
    let added = q.add(inputs.clone(), defaults());
    let add_time = t0.elapsed();
    assert_eq!(added.accepted.len(), 40);
    let stats = ui.join().unwrap();
    let total = t0.elapsed();

    let summary = finished_summary(&stats.events);
    assert_eq!(
        summary,
        Summary {
            total: 40,
            done: 40,
            ..Summary::default()
        }
    );
    let outputs: HashSet<PathBuf> = added
        .accepted
        .iter()
        .map(|&id| done_output(&stats.events, id))
        .collect();
    assert_eq!(outputs.len(), 40, "40 distinct outputs");
    for o in &outputs {
        assert!(o.is_file(), "{}", o.display());
    }
    assert!(partials(dir.path()).is_empty());
    assert!(
        stats.max_call < Duration::from_millis(100),
        "a UI-thread call took {:?}",
        stats.max_call
    );
    // The gap between two ticks is also how soon the OS runs a sleeping
    // thread again, which on a loaded CI machine can take a while (206 ms
    // once on a Windows runner) without any of our code running: only a
    // sanity bound here. The time spent in our calls is the check above;
    // the real app's frame latency is measured by the Linux e2e script.
    assert!(
        stats.max_gap < Duration::from_secs(1),
        "the UI thread stalled for {:?}",
        stats.max_gap
    );
    eprintln!(
        "ACCEPTANCE a02: 40 files in {:.1} s with {} workers; summary {:?}; add() {:?}; \
         UI thread: {} ticks, longest call {:?}, longest gap {:?}",
        total.as_secs_f64(),
        q.workers(),
        summary,
        add_time,
        stats.ticks,
        stats.max_call,
        stats.max_gap
    );
}

// ---- 3. a file several hours long ---------------------------------------------------

/// Runs a long file: measuring, then encoding with progress; cancels once
/// the encode is under way, and times the cancel. Returns the numbers.
async fn long_file_progress_and_cancel(secs: f64, label: &str) {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join(format!("long take {label}.mp3"));
    let t_gen = Instant::now();
    long_mp3(&engine, &input, secs);
    let gen_time = t_gen.elapsed();

    // Cancel while measuring first: no percentage yet, a quick stop.
    let (q, mut rx) = queue(engine.clone(), 1);
    let id = q.add(vec![input.clone()], defaults()).accepted[0];
    let marker = input.to_string_lossy().into_owned();
    assert!(procs::find_by_arg(&marker, Duration::from_secs(30)).is_some());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let t = Instant::now();
    q.cancel(id);
    let events = until_finished(&mut rx, Duration::from_secs(10)).await;
    let measure_cancel = t.elapsed();
    assert!(events.contains(&Event::Cancelled { id }), "{events:#?}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Normalizing { .. })),
        "cancelled while measuring"
    );
    assert!(
        measure_cancel < Duration::from_secs(1),
        "{measure_cancel:?}"
    );

    // Run it again: measure to the end, then the encode with progress.
    assert!(q.retry(id));
    let t_run = Instant::now();
    let mut percents: Vec<(Duration, f32)> = Vec::new();
    let mut measuring_time = None;
    let deadline = Instant::now() + Duration::from_secs_f64(secs.max(600.0));
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let e = tokio::time::timeout(left, rx.recv())
            .await
            .expect("progress in time")
            .expect("events");
        match e {
            Event::Normalizing { id: i, percent } if i == id => {
                measuring_time.get_or_insert(t_run.elapsed());
                percents.push((t_run.elapsed(), percent));
                let encoding_for = t_run.elapsed() - measuring_time.unwrap();
                if percent >= 50.0 || encoding_for > Duration::from_secs(8) {
                    break;
                }
            }
            Event::Done { .. } | Event::Failed { .. } => {
                panic!("finished before it could be cancelled: {e:?}")
            }
            _ => {}
        }
    }
    let t = Instant::now();
    q.cancel(id);
    let events = until_finished(&mut rx, Duration::from_secs(10)).await;
    let encode_cancel = t.elapsed();
    assert!(events.contains(&Event::Cancelled { id }), "{events:#?}");
    assert!(encode_cancel < Duration::from_secs(1), "{encode_cancel:?}");
    assert!(
        procs::find_by_arg(&marker, Duration::ZERO).is_none(),
        "no ffmpeg left"
    );
    assert!(partials(dir.path()).is_empty(), "no partial file");
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "only the input is left"
    );

    // Believable: starts low, only goes up, many small steps, no jump to
    // the end, and stops where the cancel came.
    let values: Vec<f32> = percents.iter().map(|(_, p)| *p).collect();
    assert!(values.windows(2).all(|w| w[1] > w[0]), "{values:?}");
    assert!(values.len() >= 8, "{} updates", values.len());
    assert!(values[0] < 5.0, "first {}", values[0]);
    let last = *values.last().unwrap();
    assert!(last < 95.0, "last {last}");
    let biggest_step = values.windows(2).map(|w| w[1] - w[0]).fold(0.0, f32::max);
    assert!(biggest_step < 10.0, "biggest step {biggest_step}");
    eprintln!(
        "ACCEPTANCE a03 {label}: {secs} s file generated in {:.1} s; cancel while measuring \
         {measure_cancel:?}; measured in {:.1} s; {} progress updates from {:.2}% to {:.2}% \
         (largest step {biggest_step:.2}) in {:.1} s of encoding; cancel while encoding \
         {encode_cancel:?}; no partial file, no ffmpeg left",
        gen_time.as_secs_f64(),
        measuring_time.unwrap().as_secs_f64(),
        values.len(),
        values[0],
        last,
        (percents.last().unwrap().0 - measuring_time.unwrap()).as_secs_f64(),
    );
}

/// §7: "A file several hours long shows believable progress and cancels
/// quickly." Ten minutes here, on every OS.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a03_long_file_progress_and_quick_cancel() {
    long_file_progress_and_cancel(600.0, "10 min").await;
}

/// The same with a 3-hour file. Several minutes, so `--run-ignored` in
/// its own CI job (and by hand).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "3-hour file: several minutes; run in the long CI job"]
async fn a03_three_hour_file_progress_and_quick_cancel() {
    long_file_progress_and_cancel(3.0 * 3600.0, "3 h").await;
}

// ---- 4. names -------------------------------------------------------------------------

/// Spaces, non-Latin scripts, emoji and punctuation, all legal on Windows.
const NAMES: [&str; 10] = [
    "two  spaces and a trailing word.wav",
    "日本語のファイル名.flac",
    "Привет, мир!.mp3",
    "émoji 🎵 test.ogg",
    "quote's & semicolon; [brackets] (1) #hash %20 +plus =eq @at ~tilde.wav",
    "عربي עברית mixed.m4a",
    "-leading dash.wav",
    "dots...in.the.name.flac",
    "Ünïcödé — 日本語 mix.opus",
    "tab-free ‘curly’ “quotes”.mp3",
];

/// §7: "File names with spaces, non-Latin characters, and punctuation
/// work."
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a04_names_with_spaces_non_latin_and_punctuation() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let inputs: Vec<PathBuf> = NAMES
        .iter()
        .map(|n| {
            let p = dir.path().join(n);
            pink(&engine, &p, 3.0);
            p
        })
        .collect();
    let (q, mut rx) = queue(engine.clone(), 2);
    let added = q.add(inputs.clone(), defaults());
    assert_eq!(added.accepted.len(), NAMES.len(), "{added:?}");
    let events = until_finished(&mut rx, Duration::from_secs(300)).await;
    assert_eq!(finished_summary(&events).done, NAMES.len());
    for (input, &id) in inputs.iter().zip(&added.accepted) {
        let output = done_output(&events, id);
        let stem = input.file_stem().unwrap().to_string_lossy();
        let ext = input.extension().unwrap().to_string_lossy();
        assert_eq!(output, dir.path().join(format!("{stem}_normalized.{ext}")));
        assert!(output.is_file());
        let m = remeasure(&*engine, &output).await;
        assert!(
            (m.input_i + 14.0).abs() <= 0.5,
            "{}: {}",
            output.display(),
            m.input_i
        );
    }
    eprintln!(
        "ACCEPTANCE a04: {} names done and re-measured at -14 +-0.5 LU: {NAMES:?}",
        NAMES.len()
    );
}

// ---- 5. empty or corrupt files ----------------------------------------------------------

/// §7: "An empty or corrupt file fails with a plain message and does not
/// stop the batch."
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a05_empty_and_corrupt_files_fail_plainly_and_the_batch_goes_on() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let good_a = dir.path().join("good a.wav");
    let good_b = dir.path().join("good b.flac");
    pink(&engine, &good_a, 3.0);
    pink(&engine, &good_b, 3.0);
    let empty = dir.path().join("empty.wav");
    ok(fixtures::zero_byte(&empty));
    let random = dir.path().join("random bytes.mp3");
    let bytes: Vec<u8> = (0..300_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    std::fs::write(&random, bytes).unwrap();
    let truncated = dir.path().join("cut in half.m4a");
    ok(fixtures::truncated(ffmpeg(&engine), &truncated));
    // Order: a bad file first, so the batch must go on after it.
    let inputs = vec![
        empty.clone(),
        good_a.clone(),
        random.clone(),
        truncated.clone(),
        good_b.clone(),
    ];
    let (q, mut rx) = queue(engine.clone(), 1);
    let ids = q.add(inputs, defaults()).accepted;
    assert_eq!(ids.len(), 5);
    let events = until_finished(&mut rx, Duration::from_secs(120)).await;
    for &bad in &[ids[0], ids[2], ids[3]] {
        let (kind, detail) = failure(&events, bad);
        assert_eq!(kind, FailureKind::Unreadable, "{detail}");
        assert_eq!(kind.message(), "Can't read this file");
        assert!(!detail.is_empty(), "the technical detail is kept");
    }
    done_output(&events, ids[1]);
    done_output(&events, ids[4]);
    let summary = finished_summary(&events);
    assert_eq!((summary.done, summary.failed), (2, 3));
    assert!(partials(dir.path()).is_empty());
    eprintln!(
        "ACCEPTANCE a05: empty, random-bytes and truncated files failed with \"Can't read this \
         file\"; the 2 good files after them finished; summary {summary:?}"
    );
}

// ---- 6. read-only output folder -------------------------------------------------------------

/// Makes `dir` refuse new files for this user, and undoes it on drop.
struct ReadOnlyDir(PathBuf);

impl ReadOnlyDir {
    fn new(dir: &Path) -> Option<Self> {
        std::fs::create_dir_all(dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            // root ignores permissions; nothing to test then.
            let probe = dir.join(".probe");
            if std::fs::write(&probe, b"x").is_ok() {
                let _ = std::fs::remove_file(&probe);
                return None;
            }
        }
        #[cfg(windows)]
        {
            // The read-only attribute does not stop new files on Windows: deny
            // "create files" and "create folders" to Everyone instead.
            let status = std::process::Command::new("icacls")
                .arg(dir)
                .args(["/deny", "*S-1-1-0:(WD,AD)"])
                .status()
                .unwrap();
            assert!(status.success());
        }
        Some(Self(dir.to_owned()))
    }
}

impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("icacls")
                .arg(&self.0)
                .args(["/remove:d", "*S-1-1-0"])
                .status();
        }
    }
}

/// §7: "A read-only output folder is reported before any processing
/// starts."
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a06_read_only_output_folder_is_reported_before_processing() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("a.wav");
    pink(&engine, &input, 3.0);
    let Some(ro) = ReadOnlyDir::new(&dir.path().join("read-only out")) else {
        eprintln!("running as root: read-only folders do not apply");
        return;
    };
    let counting = Arc::new(Counting {
        inner: engine.clone(),
        probes: AtomicUsize::new(0),
        measures: AtomicUsize::new(0),
        normalizes: AtomicUsize::new(0),
    });
    let settings = Arc::new(Settings {
        save_location: SaveLocation::Folder(ro.0.clone()),
        ..Settings::default()
    });
    let (q, mut rx) = queue(counting.clone(), 1);
    let t0 = Instant::now();
    let id = q.add(vec![input.clone()], settings).accepted[0];
    let events = until_finished(&mut rx, Duration::from_secs(30)).await;
    let took = t0.elapsed();
    let (kind, detail) = failure(&events, id);
    assert_eq!(kind, FailureKind::OutputNotWritable, "{detail}");
    assert_eq!(kind.message(), "Can't write to output folder");
    assert_eq!(counting.probes.load(Ordering::SeqCst), 0, "not even probed");
    assert_eq!(counting.measures.load(Ordering::SeqCst), 0);
    assert_eq!(counting.normalizes.load(Ordering::SeqCst), 0);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Normalizing { .. })),
        "{events:#?}"
    );
    eprintln!(
        "ACCEPTANCE a06: \"Can't write to output folder\" after {took:?}, before probe, \
         measure or encode (engine calls 0/0/0); detail: {}",
        detail.lines().next().unwrap_or_default()
    );
}

// ---- 7. the same file twice -------------------------------------------------------------------

/// §7: "Dropping the same file twice queues it once." Also the same file
/// spelled differently, and (where the volume ignores case) in other case.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a07_the_same_file_twice_is_queued_once() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    let a = dir.path().join("Song.wav");
    pink(&engine, &a, 3.0);
    let other = dir.path().join("other.wav");
    std::fs::copy(&a, &other).unwrap();

    let (q, mut rx) = queue(engine.clone(), 1);
    // Twice in one drop.
    let first = q.add(vec![a.clone(), a.clone()], defaults());
    assert_eq!(first.accepted.len(), 1);
    assert_eq!(first.duplicates, first.accepted);
    let id = first.accepted[0];

    // Again later, spelled other ways, while the row is in the queue.
    let mut spellings = vec![
        a.clone(),
        dir.path().join(".").join("Song.wav"),
        dir.path().join("sub").join("..").join("Song.wav"),
    ];
    #[cfg(unix)]
    {
        let link = dir.path().join("link to song.wav");
        std::os::unix::fs::symlink(&a, &link).unwrap();
        spellings.push(link);
    }
    let upper = dir.path().join("SONG.WAV");
    let case_insensitive = upper.exists();
    if case_insensitive {
        spellings.push(upper);
    }
    let again = q.add(spellings.clone(), defaults());
    assert!(again.accepted.is_empty(), "{again:?}");
    assert_eq!(again.duplicates, vec![id; spellings.len()]);
    // A different file is not a duplicate, and neither are hard links of
    // one file in two folders (two files to the user, P6 review).
    let other_id = q.add(vec![other], defaults()).accepted;
    assert_eq!(other_id.len(), 1);
    std::fs::create_dir(dir.path().join("snap1")).unwrap();
    std::fs::create_dir(dir.path().join("snap2")).unwrap();
    let (snap1, snap2) = (
        dir.path().join("snap1").join("track.wav"),
        dir.path().join("snap2").join("track.wav"),
    );
    std::fs::copy(&a, &snap1).unwrap();
    std::fs::hard_link(&snap1, &snap2).unwrap();
    let links = q.add(vec![snap1, snap2], defaults());
    assert_eq!(links.accepted.len(), 2, "{links:?}");

    let events = until_finished(&mut rx, Duration::from_secs(60)).await;
    let highlights = events
        .iter()
        .filter(|e| matches!(e, Event::Highlight { id: i } if *i == id))
        .count();
    let queued = events
        .iter()
        .filter(|e| matches!(e, Event::Queued { id: i, .. } if *i == id))
        .count();
    assert_eq!(queued, 1, "queued once");
    assert_eq!(
        highlights,
        1 + spellings.len(),
        "the existing row lights up"
    );
    let summary = finished_summary(&events);
    assert_eq!((summary.total, summary.done), (4, 4));
    eprintln!(
        "ACCEPTANCE a07: dropped {} times ({} spellings, case-insensitive volume: \
         {case_insensitive}): queued once, highlighted {highlights} times; hard links in two \
         folders queued as two files; summary {summary:?}",
        2 + spellings.len(),
        spellings.len()
    );
}

// ---- 9. settings --------------------------------------------------------------------------------

/// §7: "Settings survive a restart; deleting the settings file restores
/// defaults."
#[test]
fn a09_settings_survive_a_restart_and_deleting_them_restores_defaults() {
    use loudnorm_core::settings::{Conflict, Naming, OutputFormat, Target};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loudnorm").join("settings.json");
    let changed = Settings {
        target: Target::Podcast,
        true_peak_dbtp: -2.0,
        loudness_range: 7.0,
        save_location: SaveLocation::Folder(dir.path().join("out")),
        naming: Naming::Suffix("_lufs".into()),
        on_conflict: Conflict::Skip,
        output_format: OutputFormat::Lossless,
        start_on_drop: false,
        notify_on_complete: false,
        defaults_note_dismissed: true,
        ..Settings::default()
    };
    SettingsStore::at(&path).save(&changed).unwrap();
    // "Restart": a new store on the same file, as at the next launch.
    let loaded = SettingsStore::at(&path).load();
    assert_eq!(loaded.settings, changed);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);

    std::fs::remove_file(&path).unwrap();
    let reset = SettingsStore::at(&path).load();
    assert_eq!(reset.settings, Settings::default());
    assert!(reset.warnings.is_empty(), "a missing file is no problem");
    eprintln!(
        "ACCEPTANCE a09: every setting changed, saved, reloaded equal; file deleted, defaults \
         loaded without a warning"
    );
}

// ---- 10. force-quit ---------------------------------------------------------------------------------

const CHILD_ENV: &str = "LOUDNORM_ACCEPTANCE_CHILD";

/// Not a real test: the "app" that the force-quit tests start and kill. It
/// launches as the app does (instance lock, journal sweep, engine with the
/// journal as spawn observer, queue with the journal), adds the file and,
/// once the encode is under way, prints `CHILD normalizing` and either
/// waits to be killed (`hang`) or quits the way GPUI's 200 ms quit timeout
/// can: closing the queue without waiting for its cleanup, then exiting
/// (`quit-cut-short`).
#[test]
fn child_app() {
    let Some(spec) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    let spec = spec.to_string_lossy().into_owned();
    let mut parts = spec.splitn(3, '\n');
    let (mode, data_dir, input) = (
        parts.next().unwrap().to_owned(),
        PathBuf::from(parts.next().unwrap()),
        PathBuf::from(parts.next().unwrap()),
    );
    let (ffmpeg, ffprobe) = common::engine_paths().expect("engine");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let lock = instance::acquire(&data_dir).unwrap();
        let (_, journal) = lock.recover(&data_dir.join(journal::FILE_NAME), &ffmpeg);
        let engine = FfmpegEngine::new(&ffmpeg, &ffprobe).with_spawn_observer(journal.clone());
        let (q, mut rx) = Queue::with_config(
            Arc::new(engine),
            QueueConfig {
                workers: 1,
                journal: Some(journal),
            },
        );
        q.add(vec![input], defaults());
        loop {
            match rx.recv().await {
                Some(Event::Normalizing { percent, .. }) if percent >= 1.0 => break,
                Some(Event::BatchFinished { summary }) => panic!("finished early: {summary:?}"),
                Some(_) => {}
                None => panic!("events closed"),
            }
        }
        println!("CHILD normalizing");
        use std::io::Write as _;
        std::io::stdout().flush().unwrap();
        match mode.as_str() {
            "quit-cut-short" => {
                // Time for the test to find this run's ffmpeg.
                tokio::time::sleep(Duration::from_millis(800)).await;
                // GPUI gives quit handlers 200 ms; this gives cleanup ~0.
                let clean = q.close(Duration::from_millis(1)).await;
                println!("CHILD closed clean={clean}");
                std::process::exit(0);
            }
            _ => {
                tokio::time::sleep(Duration::from_secs(600)).await;
                panic!("the child app should have been killed");
            }
        }
    });
}

/// Starts [`child_app`] in `mode` and waits until its encode is under way.
/// Returns the child and the PID of its ffmpeg.
fn start_child(mode: &str, data_dir: &Path, input: &Path) -> (std::process::Child, u32) {
    use std::io::BufRead as _;
    use std::process::{Command, Stdio};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["child_app", "--exact", "--nocapture", "--test-threads=1"])
        .env(
            CHILD_ENV,
            format!("{mode}\n{}\n{}", data_dir.display(), input.display()),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            let _ = tx.send(line);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(l) if l.contains("CHILD normalizing") => break,
            Ok(_) => {}
            Err(_) => {
                let _ = child.kill();
                panic!("the child app never started encoding");
            }
        }
    }
    let marker = input.to_string_lossy().into_owned();
    let (pid, parent) =
        procs::find_by_arg(&marker, Duration::from_secs(10)).expect("the child's ffmpeg");
    assert_eq!(parent, Some(child.id()));
    // Keep reading its output so it never blocks on a full pipe.
    std::thread::spawn(move || while rx.recv().is_ok() {});
    (child, pid)
}

/// The next launch after a run that ended badly: the sweep, then a clean
/// run of the same file.
async fn next_launch_is_clean(data_dir: &Path, input: &Path, ffmpeg_pid: u32, label: &str) {
    let (ffmpeg, ffprobe) = common::engine_paths().unwrap();
    let dir = input.parent().unwrap();
    let left_before = partials(dir);
    let alive_before = procs::alive(ffmpeg_pid);

    let lock = instance::acquire(data_dir).expect("the dead app's lock is free");
    let (report, journal) = lock.recover(&data_dir.join(journal::FILE_NAME), &ffmpeg);
    let gone = procs::wait_gone(ffmpeg_pid, Duration::from_secs(3));
    if gone.is_none() {
        procs::kill(ffmpeg_pid);
        panic!("{label}: ffmpeg {ffmpeg_pid} outlived the next launch: {report:?}");
    }
    assert!(
        partials(dir).is_empty(),
        "{label}: partial files left: {:?} ({report:?})",
        partials(dir)
    );
    assert!(report.errors.is_empty(), "{label}: {report:?}");
    assert!(journal.temp_files().is_empty() && journal.pids().is_empty());
    let entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
    assert_eq!(entries.len(), 1, "{label}: only the input is left");

    // The next run of the same file is normal: no "(2)" name, no leftovers.
    let engine = FfmpegEngine::new(&ffmpeg, &ffprobe).with_spawn_observer(journal.clone());
    let (q, mut rx) = Queue::with_config(
        Arc::new(engine),
        QueueConfig {
            workers: 1,
            journal: Some(journal.clone()),
        },
    );
    let id = q.add(vec![input.to_owned()], defaults()).accepted[0];
    let events = until_finished(&mut rx, Duration::from_secs(300)).await;
    let output = done_output(&events, id);
    let stem = input.file_stem().unwrap().to_string_lossy();
    assert_eq!(output, dir.join(format!("{stem}_normalized.mp3")));
    assert!(journal.temp_files().is_empty() && journal.pids().is_empty());
    drop(lock);
    eprintln!(
        "ACCEPTANCE a10 {label}: after the kill: {} partial file(s); ffmpeg still running when \
         looked at just after the kill: {alive_before} (a snapshot: Linux and Windows stop it \
         with the app, possibly a moment later; on macOS only the sweep does); next launch \
         swept killed={:?} orphans={:?} deleted={:?}; ffmpeg gone, no partial file, and the \
         same file then ran normally to {:?}",
        left_before.len(),
        report.killed,
        report.orphans,
        report.deleted.len(),
        output.file_name().unwrap()
    );
}

/// §7: "Force-quitting mid-batch leaves no partial files and the next
/// launch is clean." The app is killed (SIGKILL; TerminateProcess on
/// Windows) while its ffmpeg is writing the output. On Linux and Windows
/// the OS stops ffmpeg with it (D-30); on macOS it keeps running until the
/// next launch's sweep kills it. Either way the partial file is gone after
/// the next launch, which then runs normally.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a10_force_quit_mid_batch_then_the_next_launch_is_clean() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("app data");
    let media = dir.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let input = media.join("force quit 強制終了.mp3");
    long_mp3(&engine, &input, 600.0);

    let (mut child, ffmpeg_pid) = start_child("hang", &data_dir, &input);
    assert!(!partials(&media).is_empty(), "the encode is writing");
    child.kill().unwrap();
    child.wait().unwrap();
    next_launch_is_clean(&data_dir, &input, ffmpeg_pid, "force-quit").await;
}

/// Close and quit hardening: a quit that does not wait for the queue
/// (GPUI's 200 ms quit timeout, a logout) leaves at most what the next
/// launch cleans up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a10_quit_that_cuts_the_cleanup_short_is_cleaned_up_next_launch() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("app data");
    let media = dir.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let input = media.join("quit cut short.mp3");
    long_mp3(&engine, &input, 600.0);

    let (mut child, ffmpeg_pid) = start_child("quit-cut-short", &data_dir, &input);
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
    next_launch_is_clean(&data_dir, &input, ffmpeg_pid, "quit cut short").await;
}

/// The normal close path (the close prompt's "Cancel files and close"):
/// `Queue::close` stops the engine and removes the partial file within its
/// grace time, so nothing is left even without a next launch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a10_close_completes_and_leaves_nothing() {
    let Some(engine) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("closing.mp3");
    long_mp3(&engine, &input, 600.0);
    let (q, mut rx) = queue(engine.clone(), 1);
    q.add(vec![input.clone()], defaults());
    loop {
        match tokio::time::timeout(Duration::from_secs(120), rx.recv()).await {
            Ok(Some(Event::Normalizing { percent, .. })) if percent >= 1.0 => break,
            Ok(Some(_)) => {}
            other => panic!("{other:?}"),
        }
    }
    assert!(!partials(dir.path()).is_empty());
    let marker = input.to_string_lossy().into_owned();
    let (pid, _) = procs::find_by_arg(&marker, Duration::from_secs(5)).unwrap();
    let t0 = Instant::now();
    let clean = q.close(Duration::from_secs(3)).await;
    let took = t0.elapsed();
    assert!(clean);
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert!(!procs::alive(pid));
    assert!(partials(dir.path()).is_empty());
    eprintln!("ACCEPTANCE a10 close: queue closed clean in {took:?}; ffmpeg gone, no partial file");
}
