//! The core side of the app: the tokio runtime it owns, the single-instance
//! lock, the crash journal and the engine (launch steps 2–4, D-39).
//!
//! No core call runs on the GPUI thread except the quick ones (queue state
//! changes behind one mutex): the engine and the queue's jobs run on this
//! runtime (build plan §5, concurrency rule).

use std::sync::Arc;

use loudnorm_core::engine::{Engine, FfmpegEngine, PINNED_HASHES};
use loudnorm_core::instance::{self, InstanceError, InstanceLock};
use loudnorm_core::journal::{self, Journal};
use loudnorm_core::queue::{Event, Queue, QueueConfig, default_workers};
use loudnorm_core::settings::{LoadOutcome, SettingsStore};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::platform::{self, EnginePaths};

/// Everything the app keeps from launch to exit.
pub struct Backend {
    pub runtime: Runtime,
    pub engine: Arc<dyn Engine>,
    pub engine_paths: EnginePaths,
    pub journal: Option<Arc<Journal>>,
    /// The settings, read on their own thread from the very start of
    /// launch, so the UI thread never waits on the disk for them.
    pub settings: std::sync::mpsc::Receiver<LoadOutcome>,
    /// Held until the process exits; the OS releases it then.
    _lock: Option<InstanceLock>,
}

/// How launch went.
pub enum Launch {
    Ready(Box<Backend>),
    /// Another copy holds the instance lock.
    AlreadyRunning,
}

impl Backend {
    /// Launch steps 2–4: the instance lock, journal recovery, and the engine
    /// with the journal as its spawn observer.
    pub fn launch() -> Launch {
        // Settings first, in parallel with everything else (P6: no settings
        // IO on the UI thread).
        let (settings_tx, settings) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("settings-load".into())
            .spawn(move || {
                let _ = settings_tx.send(SettingsStore::at_default_location().load());
            });
        if let Err(e) = spawned {
            log::error!("settings not loaded: {e}");
        }
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("loudnorm-core")
            // Time for the queue, IO for the engine's child processes.
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => platform::fail(1, &format!("could not start the worker runtime: {e}")),
        };
        let engine_paths = platform::engine_paths();
        log::info!(
            "engine: ffmpeg {} (found={}, searched {:?})",
            engine_paths.ffmpeg.display(),
            engine_paths.found,
            engine_paths.searched
        );

        let (lock, journal) = match platform::data_dir() {
            Some(dir) => match instance::acquire(&dir) {
                Ok(lock) => {
                    let journal_path = dir.join(journal::FILE_NAME);
                    let (report, journal) = lock.recover(&journal_path, &engine_paths.ffmpeg);
                    log::info!(
                        "journal {}: swept killed={:?} orphans={:?} deleted={:?} ignored_pids={:?} \
                         ignored_files={:?} errors={:?}",
                        journal_path.display(),
                        report.killed,
                        report.orphans,
                        report.deleted,
                        report.ignored_pids,
                        report.ignored_files,
                        report.errors
                    );
                    (Some(lock), Some(journal))
                }
                Err(InstanceError::AlreadyRunning { path }) => {
                    log::warn!("another copy is running (lock {})", path.display());
                    return Launch::AlreadyRunning;
                }
                // Decision 8: the app still launches, without the journal
                // and its sweep (both are only safe while holding the lock).
                Err(e @ InstanceError::Io { .. }) => {
                    log::error!("{e}; running without the crash journal");
                    (None, None)
                }
            },
            None => {
                log::error!("no per-user data directory; running without the crash journal");
                (None, None)
            }
        };

        let mut engine = FfmpegEngine::new(&engine_paths.ffmpeg, &engine_paths.ffprobe);
        // The launch check verifies the exact pinned build where packaging
        // ships it byte for byte (Linux .deb/AppImage, Windows installer,
        // dev builds: checked in app-build.yml). macOS signing rewrites the
        // binaries, so there the check is format + version + test encode;
        // packaging verifies the hash before signing.
        if cfg!(not(target_os = "macos"))
            && let Some(pinned) = PINNED_HASHES
        {
            engine = engine.with_pinned_hashes(pinned);
        }
        if let Some(j) = &journal {
            engine = engine.with_spawn_observer(j.clone());
        }
        Launch::Ready(Box::new(Backend {
            runtime,
            engine: Arc::new(engine),
            engine_paths,
            journal,
            settings,
            _lock: lock,
        }))
    }

    /// Launch step 6: the queue, created inside the app's runtime.
    pub fn start_queue(&self) -> (Arc<Queue>, UnboundedReceiver<Event>) {
        let _inside = self.runtime.enter();
        let (queue, events) = Queue::with_config(
            Arc::clone(&self.engine),
            QueueConfig {
                workers: default_workers(),
                journal: self.journal.clone(),
            },
        );
        log::info!("queue: {} workers", queue.workers());
        (Arc::new(queue), events)
    }

    /// The technical detail of a failed self-check, for the engine error
    /// view (§4.4).
    pub fn engine_error_detail(&self, error: &dyn std::fmt::Display) -> String {
        let searched: Vec<String> = self
            .engine_paths
            .searched
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        let mut detail = format!("{error}\nffmpeg: {}", self.engine_paths.ffmpeg.display());
        detail.push_str(&format!(
            "\nffprobe: {}",
            self.engine_paths.ffprobe.display()
        ));
        if !self.engine_paths.found {
            detail.push_str(&format!(
                "\nffmpeg was not found in: {}",
                searched.join(", ")
            ));
        }
        detail
    }
}
