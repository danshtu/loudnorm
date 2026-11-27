//! The single-instance lock.
//!
//! Two running copies of the app would share one crash journal, and the
//! second one's launch [`journal::sweep`] would kill the first one's engine
//! processes and delete its temp files. So the app takes an exclusive lock
//! on `instance.lock` in its data directory **before** it sweeps, and holds
//! it until it exits:
//!
//! ```no_run
//! # use std::path::Path;
//! # use std::sync::Arc;
//! # use loudnorm_core::engine::{Engine, FfmpegEngine};
//! # fn app(data_dir: &Path, ffmpeg: &Path, ffprobe: &Path) {
//! use loudnorm_core::instance::{self, InstanceError};
//! use loudnorm_core::journal;
//! use loudnorm_core::queue::{Queue, QueueConfig};
//!
//! let (lock, journal) = match instance::acquire(data_dir) {
//!     Ok(lock) => {
//!         // The only copy: sweep the last run's leftovers, then open
//!         // this run's journal.
//!         let (_report, journal) = lock.recover(&data_dir.join(journal::FILE_NAME), ffmpeg);
//!         (Some(lock), Some(journal))
//!     }
//!     // Another copy is running: bring it to the front and exit.
//!     Err(InstanceError::AlreadyRunning { .. }) => return,
//!     // The lock cannot be taken at all (for example a read-only data
//!     // directory). The app must still launch (decision 8): log the
//!     // error and run without the crash journal and its sweep, which
//!     // are only safe while holding the lock.
//!     Err(e @ InstanceError::Io { .. }) => {
//!         eprintln!("{e}");
//!         (None, None)
//!     }
//! };
//! let mut engine = FfmpegEngine::new(ffmpeg, ffprobe);
//! if let Some(j) = &journal {
//!     engine = engine.with_spawn_observer(j.clone());
//! }
//! let engine: Arc<dyn Engine> = Arc::new(engine);
//! let (queue, events) = Queue::with_config(
//!     engine,
//!     QueueConfig { journal, ..QueueConfig::default() },
//! );
//! // ... keep `lock` alive until the app exits.
//! # let _ = (lock, queue, events);
//! # }
//! ```
//!
//! [`journal::sweep`] and [`Journal::open`] take an `&InstanceLock`, so
//! neither can run without it.
//!
//! The operating system releases the lock when the file is closed: when the
//! [`InstanceLock`] is dropped, and when the process dies in any way,
//! including a force-quit. The lock file itself is left in place (deleting
//! it would race with a starting copy).

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::journal::{self, Journal, SweepReport};

/// The lock file's name inside the app data directory.
pub const LOCK_FILE_NAME: &str = "instance.lock";

/// Proof that this process is the only running copy of the app. Keep it
/// alive for as long as the app runs.
#[derive(Debug)]
pub struct InstanceLock {
    // Holding the open, locked file is what holds the lock.
    _file: File,
    path: PathBuf,
}

/// Why [`acquire`] failed.
#[derive(Debug, thiserror::Error)]
pub enum InstanceError {
    /// Another process holds the lock.
    #[error("another copy of the app is already running (lock file {})", path.display())]
    AlreadyRunning { path: PathBuf },
    /// The lock file could not be created or locked.
    #[error("could not take the instance lock {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// Takes the exclusive lock on `app_data_dir/instance.lock`, creating the
/// directory and the file if needed. Never waits: if another process holds
/// the lock, returns [`InstanceError::AlreadyRunning`] at once.
///
/// Hold it for [`InstanceLock::recover`] (or [`journal::sweep`]). On
/// [`InstanceError::Io`] the app still launches, without a journal (see the
/// module docs).
pub fn acquire(app_data_dir: &Path) -> Result<InstanceLock, InstanceError> {
    let path = app_data_dir.join(LOCK_FILE_NAME);
    let io_err = |source| InstanceError::Io {
        path: path.clone(),
        source,
    };
    fs::create_dir_all(app_data_dir).map_err(io_err)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(io_err)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(InstanceError::AlreadyRunning { path }),
        Err(TryLockError::Error(e)) => return Err(io_err(e)),
    }
    // For whoever looks at the file; nothing reads it. Best-effort.
    let _ = file
        .set_len(0)
        .and_then(|()| writeln!(file, "{}", std::process::id()));
    Ok(InstanceLock { _file: file, path })
}

impl InstanceLock {
    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Launch recovery, safe because this is the only copy running: sweeps
    /// what a previous run left in the journal at `journal_path` (killing
    /// its engine processes that run `bundled_ffmpeg` and deleting its temp
    /// files), then opens the journal for this run.
    pub fn recover(
        &self,
        journal_path: &Path,
        bundled_ffmpeg: &Path,
    ) -> (SweepReport, Arc<Journal>) {
        let report = journal::sweep(self, journal_path, bundled_ffmpeg);
        (report, Journal::open(self, journal_path))
    }
}
