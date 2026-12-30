//! Background import queue (`L2` brief, `03` §4.1).
//!
//! Runs [`crate::analysis::analyze_file`] on a bounded worker pool, reports
//! [`ImportEvent`]s, supports per-track cancellation, and lowers concurrency
//! to 1 while audio is playing on machines with 4 cores or fewer.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use loudnorm_core::engine::Engine;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

use crate::analysis::analyze_file;
use crate::pcm_cache::PcmCache;
use crate::types::{ImportError, ImportEvent, TrackId};

/// Default minimum free disk space required before decoding into the PCM cache (`03` §10).
pub const DEFAULT_MIN_FREE_BYTES: u64 = 256 * 1024 * 1024;

/// Function returning available free space in bytes for a directory.
pub type FreeSpaceFn = Arc<dyn Fn(&Path) -> io::Result<u64> + Send + Sync>;

/// Configuration for [`ImportQueue`].
#[derive(Clone)]
pub struct ImportConfig {
    /// Maximum concurrent imports when idle (clamped to `1..=4`).
    pub max_workers: usize,
    /// Maximum concurrent imports while playing (default: `1` on `<= 4` cores,
    /// else `max_workers`).
    pub playing_workers: usize,
    /// Minimum free bytes required on the PCM cache volume before starting a decode (`03` §10).
    pub min_free_bytes: u64,
    /// Disk free-space probe (defaults to `fs4::available_space`; injectable for tests).
    pub free_space: FreeSpaceFn,
}

impl std::fmt::Debug for ImportConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportConfig")
            .field("max_workers", &self.max_workers)
            .field("playing_workers", &self.playing_workers)
            .field("min_free_bytes", &self.min_free_bytes)
            .finish_non_exhaustive()
    }
}

impl Default for ImportConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4);
        let max_workers = (cores / 2).clamp(1, 4);
        let playing_workers = if cores <= 4 { 1 } else { max_workers };
        Self {
            max_workers,
            playing_workers,
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
            free_space: Arc::new(|dir: &Path| fs4::available_space(dir)),
        }
    }
}

struct SharedState {
    config: ImportConfig,
    is_playing: AtomicBool,
    active_workers: Mutex<usize>,
    cancellations: Mutex<HashMap<TrackId, CancellationToken>>,
    slot_notify: Notify,
}

impl SharedState {
    fn allowed_workers(&self) -> usize {
        if self.is_playing.load(Ordering::Relaxed) {
            self.config.playing_workers.max(1)
        } else {
            self.config.max_workers.max(1)
        }
    }
}

/// Manages background track imports and emits [`ImportEvent`]s.
pub struct ImportQueue {
    engine: Arc<dyn Engine>,
    cache: Arc<PcmCache>,
    events_tx: mpsc::UnboundedSender<ImportEvent>,
    state: Arc<SharedState>,
}

impl ImportQueue {
    /// Creates a new import queue and returns `(queue, events_receiver)`.
    #[must_use]
    pub fn new(
        engine: Arc<dyn Engine>,
        cache: Arc<PcmCache>,
        config: ImportConfig,
    ) -> (Self, mpsc::UnboundedReceiver<ImportEvent>) {
        let config = ImportConfig {
            max_workers: config.max_workers.clamp(1, 4),
            playing_workers: config.playing_workers.clamp(1, 4),
            min_free_bytes: config.min_free_bytes,
            free_space: config.free_space,
        };
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let state = Arc::new(SharedState {
            config,
            is_playing: AtomicBool::new(false),
            active_workers: Mutex::new(0),
            cancellations: Mutex::new(HashMap::new()),
            slot_notify: Notify::new(),
        });
        (
            Self {
                engine,
                cache,
                events_tx,
                state,
            },
            events_rx,
        )
    }

    /// Tells the queue whether audio is currently playing (lowers worker limit when configured).
    pub fn set_playing(&self, playing: bool) {
        let prev = self.state.is_playing.swap(playing, Ordering::Relaxed);
        if prev && !playing {
            self.state.slot_notify.notify_waiters();
        }
    }

    /// Returns the number of currently active import jobs.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.state.active_workers.lock().map(|g| *g).unwrap_or(0)
    }

    /// Enqueues one track for background analysis.
    pub fn enqueue(&self, track: TrackId, path: PathBuf) {
        let cancel = CancellationToken::new();
        if let Ok(mut map) = self.state.cancellations.lock()
            && let Some(old) = map.insert(track.clone(), cancel.clone())
        {
            old.cancel();
        }

        let engine = self.engine.clone();
        let cache = self.cache.clone();
        let events_tx = self.events_tx.clone();
        let state = self.state.clone();

        tokio::spawn(async move {
            // Wait for a worker slot respecting `is_playing` and `cancel`.
            let acquired = loop {
                if cancel.is_cancelled() {
                    break false;
                }
                let notified = state.slot_notify.notified();
                {
                    let mut active = state.active_workers.lock().unwrap();
                    if *active < state.allowed_workers() {
                        *active += 1;
                        break true;
                    }
                }
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => break false,
                    () = notified => {}
                }
            };

            if !acquired {
                cleanup_token(&state, &track, &cancel);
                let _ = events_tx.send(ImportEvent::Failed {
                    track,
                    reason: ImportError::Cancelled,
                });
                return;
            }

            // Pre-check free disk space on the PCM cache volume before spawning FFmpeg (`03` §10).
            if state.config.min_free_bytes > 0
                && let Ok(avail) = (state.config.free_space)(cache.dir())
                && avail < state.config.min_free_bytes
            {
                tracing::warn!(
                    track = %track.0,
                    path = %path.display(),
                    avail_bytes = avail,
                    min_free_bytes = state.config.min_free_bytes,
                    "import skipped: not enough disk space"
                );
                {
                    let mut active = state.active_workers.lock().unwrap();
                    *active = active.saturating_sub(1);
                }
                state.slot_notify.notify_one();
                cleanup_token(&state, &track, &cancel);
                let _ = events_tx.send(ImportEvent::Failed {
                    track,
                    reason: ImportError::DiskFull,
                });
                return;
            }

            // Forward progress updates from analyze_file into ImportEvent::Progress.
            let (prog_tx, mut prog_rx) = mpsc::channel::<Option<f32>>(16);
            let prog_events = events_tx.clone();
            let prog_track = track.clone();
            let prog_task = tokio::spawn(async move {
                while let Some(fraction) = prog_rx.recv().await {
                    let _ = prog_events.send(ImportEvent::Progress {
                        track: prog_track.clone(),
                        fraction,
                    });
                }
            });

            let result = analyze_file(
                engine.as_ref(),
                cache.as_ref(),
                &path,
                Some(prog_tx),
                &cancel,
            )
            .await;
            let _ = prog_task.await;

            // Release worker slot and notify waiting jobs.
            {
                let mut active = state.active_workers.lock().unwrap();
                *active = active.saturating_sub(1);
            }
            state.slot_notify.notify_one();
            cleanup_token(&state, &track, &cancel);

            match result {
                Ok(res) => {
                    tracing::info!(
                        track = %track.0,
                        path = %path.display(),
                        lufs = format_args!("{:.1}", res.analysis.integrated_lufs),
                        true_peak_dbtp = format_args!("{:.1}", res.analysis.true_peak_dbtp),
                        frames = res.analysis.frames,
                        damaged = res.analysis.damaged,
                        "import ready"
                    );
                    let _ = events_tx.send(ImportEvent::Ready {
                        track,
                        analysis: res.analysis,
                    });
                }
                Err(ImportError::Cancelled) => {
                    tracing::debug!(track = %track.0, path = %path.display(), "import cancelled");
                    let _ = events_tx.send(ImportEvent::Failed {
                        track,
                        reason: ImportError::Cancelled,
                    });
                }
                Err(reason) => {
                    let detail = loudnorm_core::log::redact_detail(&reason.to_string());
                    tracing::warn!(
                        track = %track.0,
                        path = %path.display(),
                        error = %detail,
                        "import failed"
                    );
                    let _ = events_tx.send(ImportEvent::Failed { track, reason });
                }
            }
        });
    }

    /// Cancels one queued or running import job.
    pub fn cancel(&self, track: &TrackId) -> bool {
        if let Ok(map) = self.state.cancellations.lock()
            && let Some(tok) = map.get(track)
        {
            tok.cancel();
            return true;
        }
        false
    }

    /// Cancels all queued and running import jobs.
    pub fn cancel_all(&self) {
        if let Ok(map) = self.state.cancellations.lock() {
            for tok in map.values() {
                tok.cancel();
            }
        }
    }
}

fn cleanup_token(state: &SharedState, track: &TrackId, cancel: &CancellationToken) {
    if let Ok(mut map) = state.cancellations.lock()
        && map
            .get(track)
            .is_some_and(|t| t.is_cancelled() == cancel.is_cancelled())
    {
        map.remove(track);
    }
}
