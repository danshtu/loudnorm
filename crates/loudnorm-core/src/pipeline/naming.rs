//! Output names, reservations between concurrent jobs, the temp file and the
//! final rename (handoff §4.2, decision 5, D-07).

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::journal::Journal;
use crate::settings::Conflict;

/// Output names that running jobs have claimed, so two jobs never write the
/// same file (for example `a.wav` and `a.mp3` both becoming
/// `a_normalized.flac` under forced lossless). Names compare
/// case-insensitively on Windows and macOS, whose file systems usually do.
#[derive(Debug, Default)]
pub(crate) struct Reservations {
    taken: Mutex<HashSet<OsString>>,
}

/// A claimed output name; released when dropped.
#[derive(Debug)]
pub(crate) struct Reservation {
    owner: Arc<Reservations>,
    key: OsString,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.owner
            .taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// The comparison key of `path`: its directory resolved (so two spellings of
/// one folder match) plus its file name, case-folded where the OS ignores
/// case.
fn key(path: &Path) -> OsString {
    let (dir, name) = (path.parent(), path.file_name());
    let joined = match (dir.and_then(|d| fs::canonicalize(d).ok()), name) {
        (Some(d), Some(n)) => d.join(n),
        _ => path.to_owned(),
    };
    if cfg!(any(windows, target_os = "macos")) {
        joined.to_string_lossy().to_lowercase().into()
    } else {
        joined.into_os_string()
    }
}

impl Reservations {
    fn try_take(self: &Arc<Self>, path: &Path) -> Option<Reservation> {
        let key = key(path);
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        taken.insert(key.clone()).then(|| Reservation {
            owner: Arc::clone(self),
            key,
        })
    }

    /// `true` if `path` is claimed by a running job.
    #[cfg(test)]
    fn is_taken(&self, path: &Path) -> bool {
        self.taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&key(path))
    }
}

/// How the final rename may treat an existing file at the output path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Replace {
    /// Replace it (overwrite policy, or overwriting the original).
    Yes,
    /// Never replace it: rename-with-counter or skip.
    No,
}

/// An output path picked for one job.
#[derive(Debug)]
pub(crate) struct Picked {
    pub path: PathBuf,
    pub replace: Replace,
    /// The counter used, 1 for none (for picking again at finalize time).
    pub counter: u32,
    _reservation: Reservation,
}

/// The parts an output name is built from: `<base>.<ext>` in `dir`, with
/// ` (n)` before the dot for counters.
#[derive(Debug, Clone)]
pub(crate) struct NameSpec {
    pub dir: PathBuf,
    /// The input stem plus the suffix.
    pub base: OsString,
    pub ext: String,
    pub conflict: Conflict,
    /// Overwrite-original mode where the output is the input itself.
    pub is_original: bool,
}

impl NameSpec {
    pub fn path(&self, counter: u32) -> PathBuf {
        let mut name = self.base.clone();
        if counter > 1 {
            name.push(format!(" ({counter})"));
        }
        if !self.ext.is_empty() {
            name.push(".");
            name.push(&self.ext);
        }
        self.dir.join(name)
    }
}

/// Why no output name was picked.
#[derive(Debug)]
pub(crate) enum NoPick {
    /// Skip policy and the name exists or is claimed.
    Skip(PathBuf),
    /// Thousands of numbered copies exist; something is wrong.
    TooMany,
}

/// Highest counter tried before giving up.
const MAX_COUNTER: u32 = 10_000;

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Picks and claims the output path, starting at counter `from` (1 = no
/// counter).
pub(crate) fn pick(
    reservations: &Arc<Reservations>,
    spec: &NameSpec,
    from: u32,
) -> Result<Picked, NoPick> {
    if spec.is_original {
        // The output is the input; queue de-duplication keeps a second job
        // on the same file out, so a clash here is a bug: count up anyway
        // rather than corrupt the original.
        let path = spec.path(1);
        if let Some(r) = reservations.try_take(&path) {
            return Ok(Picked {
                path,
                replace: Replace::Yes,
                counter: 1,
                _reservation: r,
            });
        }
    }
    for counter in from.max(1)..=MAX_COUNTER {
        let path = spec.path(counter);
        let on_disk = exists(&path);
        match spec.conflict {
            Conflict::Skip => {
                if on_disk {
                    return Err(NoPick::Skip(path));
                }
                return match reservations.try_take(&path) {
                    Some(r) => Ok(Picked {
                        path,
                        replace: Replace::No,
                        counter,
                        _reservation: r,
                    }),
                    None => Err(NoPick::Skip(path)),
                };
            }
            Conflict::Overwrite if counter == 1 => {
                // Replace what is on disk, but never another job's output:
                // then fall through to a counter.
                if let Some(r) = reservations.try_take(&path) {
                    return Ok(Picked {
                        path,
                        replace: Replace::Yes,
                        counter,
                        _reservation: r,
                    });
                }
            }
            Conflict::Overwrite | Conflict::RenameWithCounter => {
                if on_disk {
                    continue;
                }
                if let Some(r) = reservations.try_take(&path) {
                    return Ok(Picked {
                        path,
                        replace: Replace::No,
                        counter,
                        _reservation: r,
                    });
                }
            }
        }
    }
    Err(NoPick::TooMany)
}

/// The partial output: `.<stem>.loudnorm-<jobid>.partial.<ext>` in the
/// destination directory. Recorded in the journal before it is created, and
/// deleted (then forgotten) when dropped unless it was renamed into place:
/// on errors, cancel, a dropped future and panics alike.
#[derive(Debug)]
pub(crate) struct TempOutput {
    path: PathBuf,
    journal: Option<Arc<Journal>>,
    done: bool,
}

/// Longest stem (in characters) copied into a temp file name, so the name
/// stays well under the usual 255-byte limit.
const TEMP_STEM_CHARS: usize = 60;

impl TempOutput {
    /// Creates the temp file (exclusively, so a file that is not ours is
    /// never reused or deleted).
    pub fn create(
        dir: &Path,
        stem: &OsStr,
        job_id: u64,
        ext: &str,
        journal: Option<Arc<Journal>>,
    ) -> io::Result<Self> {
        let stem: String = stem
            .to_string_lossy()
            .chars()
            .take(TEMP_STEM_CHARS)
            .collect();
        let ext = if ext.is_empty() { "tmp" } else { ext };
        for attempt in 1..=100u32 {
            let id = if attempt == 1 {
                job_id.to_string()
            } else {
                format!("{job_id}-{attempt}")
            };
            let path = dir.join(format!(".{stem}.loudnorm-{id}.partial.{ext}"));
            if let Some(j) = &journal {
                j.add_temp(&path);
            }
            let mut temp = Self {
                path,
                journal: journal.clone(),
                done: false,
            };
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp.path)
            {
                Ok(_) => return Ok(temp),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    // Not ours: forget it without deleting it.
                    temp.forget();
                }
                Err(e) => {
                    temp.forget();
                    return Err(e);
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "too many leftover temp files",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Drops the journal entry without deleting the file.
    fn forget(&mut self) {
        self.done = true;
        if let Some(j) = &self.journal {
            j.remove_temp(&self.path);
        }
    }

    /// Moves the temp file to `target`.
    ///
    /// - [`Replace::Yes`]: an atomic rename over whatever is there.
    /// - [`Replace::No`]: never replaces an existing file. A hard link fails
    ///   if the target exists, which makes "check and create" atomic; where
    ///   hard links are unsupported it falls back to check-then-rename.
    ///
    /// Returns `Err(AlreadyExists)` when `Replace::No` finds a file there; the
    /// temp file is then still in place for another try.
    pub fn persist(&mut self, target: &Path, replace: Replace) -> io::Result<()> {
        match replace {
            Replace::Yes => fs::rename(&self.path, target)?,
            Replace::No => match fs::hard_link(&self.path, target) {
                Ok(()) => {
                    // Both names point at the file now; drop the temp one.
                    let _ = fs::remove_file(&self.path);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
                Err(_) => {
                    if exists(target) {
                        return Err(io::ErrorKind::AlreadyExists.into());
                    }
                    fs::rename(&self.path, target)?;
                }
            },
        }
        self.forget();
        Ok(())
    }
}

impl Drop for TempOutput {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        // On Windows a file still open in a dying child cannot be deleted at
        // once; retry briefly. If it still fails the journal entry stays, so
        // the next launch's sweep deletes it.
        for attempt in 0..20 {
            match fs::remove_file(&self.path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    if attempt == 19 {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                _ => break,
            }
        }
        self.forget();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(dir: &Path, conflict: Conflict) -> NameSpec {
        NameSpec {
            dir: dir.to_owned(),
            base: "a_normalized".into(),
            ext: "flac".into(),
            conflict,
            is_original: false,
        }
    }

    #[test]
    fn counter_skips_files_and_reservations() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(Reservations::default());
        let s = spec(dir.path(), Conflict::RenameWithCounter);
        fs::write(s.path(1), b"x").unwrap();
        let first = pick(&r, &s, 1).unwrap();
        assert_eq!(first.path, dir.path().join("a_normalized (2).flac"));
        let second = pick(&r, &s, 1).unwrap();
        assert_eq!(second.path, dir.path().join("a_normalized (3).flac"));
        drop(first);
        assert!(!r.is_taken(&dir.path().join("a_normalized (2).flac")));
    }

    #[test]
    fn overwrite_and_skip() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(Reservations::default());
        let s = spec(dir.path(), Conflict::Overwrite);
        fs::write(s.path(1), b"x").unwrap();
        let a = pick(&r, &s, 1).unwrap();
        assert_eq!((a.path.clone(), a.replace), (s.path(1), Replace::Yes));
        // A second job never overwrites the first one's output.
        let b = pick(&r, &s, 1).unwrap();
        assert_eq!((b.path.clone(), b.replace), (s.path(2), Replace::No));

        let skip = spec(dir.path(), Conflict::Skip);
        assert!(matches!(pick(&r, &skip, 1), Err(NoPick::Skip(_))));
        let fresh = NameSpec {
            base: "b".into(),
            ..skip
        };
        let c = pick(&r, &fresh, 1).unwrap();
        assert!(matches!(pick(&r, &fresh, 1), Err(NoPick::Skip(_))));
        drop(c);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn reservations_ignore_case_where_the_os_does() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(Reservations::default());
        let _a = r.try_take(&dir.path().join("A.flac")).unwrap();
        assert!(r.try_take(&dir.path().join("a.FLAC")).is_none());
    }

    #[test]
    fn temp_file_is_deleted_unless_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let t = TempOutput::create(dir.path(), "x".as_ref(), 7, "wav", None).unwrap();
        let p = t.path().to_owned();
        assert_eq!(p.file_name().unwrap(), ".x.loudnorm-7.partial.wav");
        assert!(p.exists());
        drop(t);
        assert!(!p.exists());

        // An existing file with the same name is not ours: kept, and a new
        // name is used.
        fs::write(&p, b"keep").unwrap();
        let mut t = TempOutput::create(dir.path(), "x".as_ref(), 7, "wav", None).unwrap();
        assert_ne!(t.path(), p);
        let target = dir.path().join("x.wav");
        fs::write(&target, b"existing").unwrap();
        assert_eq!(
            t.persist(&target, Replace::No).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&target).unwrap(), b"existing");
        t.persist(&target, Replace::Yes).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"");
        assert_eq!(fs::read(&p).unwrap(), b"keep");
    }
}
