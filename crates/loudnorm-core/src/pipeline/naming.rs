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

/// Paths no output may land on, shared by all jobs of a batch:
///
/// - **Taken:** output names claimed by running jobs, so two jobs never
///   write the same file (for example `a.wav` and `a.mp3` both becoming
///   `a_normalized.flac` under forced lossless).
/// - **Kept:** outputs of finished jobs, still claimed until
///   [`Reservations::release_batch`], so a later job of the same batch gets
///   `(2)` instead of overwriting them.
/// - **Protected:** inputs (of every job of the batch), never overwritten
///   by an output, even under the overwrite policy or through a symlink.
///
/// Paths compare by their resolved location (symlinks followed), and
/// case-insensitively on Windows and macOS, whose file systems usually do.
#[derive(Debug, Default)]
pub(crate) struct Reservations {
    inner: Mutex<Sets>,
}

#[derive(Debug, Default)]
struct Sets {
    taken: HashSet<OsString>,
    kept: HashSet<OsString>,
    protected: HashSet<OsString>,
}

/// A claimed output name; released when dropped, unless kept.
#[derive(Debug)]
pub(crate) struct Reservation {
    owner: Arc<Reservations>,
    key: OsString,
}

impl Reservation {
    /// Keeps the name claimed after the job ends, until the batch is
    /// released. `output` is the file now at the name: its key is taken
    /// again and kept too, because the rename can change what the name
    /// resolves to (a symlink at the output name, replaced by the output
    /// under the overwrite policy, resolved to its target before and to
    /// itself after; P3 re-review).
    pub fn keep(self, output: &Path) {
        let now = key(output);
        let mut sets = self.owner.lock();
        sets.kept.insert(self.key.clone());
        if now != self.key {
            sets.taken.insert(now.clone());
            sets.kept.insert(now);
        }
        drop(sets);
        std::mem::forget(self);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.owner.lock().taken.remove(&self.key);
    }
}

/// The comparison key of `path`: the resolved file if it exists (so a
/// symlink matches its target), otherwise its resolved directory plus its
/// name; case-folded where the OS ignores case.
pub(crate) fn key(path: &Path) -> OsString {
    let resolved = fs::canonicalize(path).ok().or_else(|| {
        let (dir, name) = (path.parent()?, path.file_name()?);
        Some(fs::canonicalize(dir).ok()?.join(name))
    });
    let joined = resolved.unwrap_or_else(|| path.to_owned());
    if cfg!(any(windows, target_os = "macos")) {
        joined.to_string_lossy().to_lowercase().into()
    } else {
        joined.into_os_string()
    }
}

impl Reservations {
    fn lock(&self) -> std::sync::MutexGuard<'_, Sets> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Claims `path`, unless another job has it or it is a protected input
    /// (allowed only for overwrite-original replacing its own input).
    fn try_take(self: &Arc<Self>, path: &Path, allow_protected: bool) -> Option<Reservation> {
        let key = key(path);
        let mut sets = self.lock();
        if !allow_protected && sets.protected.contains(&key) {
            return None;
        }
        sets.taken.insert(key.clone()).then(|| Reservation {
            owner: Arc::clone(self),
            key,
        })
    }

    /// Never writes an output over `input`.
    pub fn protect(&self, input: &Path) {
        let key = key(input);
        self.lock().protected.insert(key);
    }

    /// [`Reservations::protect`] with keys made by [`key`] beforehand, so
    /// the file system is not touched while a caller's lock is held.
    pub fn protect_keys(&self, keys: impl IntoIterator<Item = OsString>) {
        self.lock().protected.extend(keys);
    }

    /// Ends a batch: forgets kept outputs and protected inputs. Running jobs
    /// keep their claims.
    pub fn release_batch(&self) {
        let mut sets = self.lock();
        let kept = std::mem::take(&mut sets.kept);
        for k in kept {
            sets.taken.remove(&k);
        }
        sets.protected.clear();
    }

    /// Runs `rename` (the final rename of an output onto `path`) unless
    /// `path` is a protected input, in which case it returns `None` without
    /// running it. The lock is held during `rename`, so an input protected
    /// by a concurrent drop is either seen here or protected only after the
    /// rename (D-38: a job that picked its name before a later drop must
    /// still not replace that drop's input).
    pub fn unless_protected<T>(&self, path: &Path, rename: impl FnOnce() -> T) -> Option<T> {
        let key = key(path);
        let sets = self.lock();
        if sets.protected.contains(&key) {
            return None;
        }
        let out = rename();
        drop(sets);
        Some(out)
    }

    /// `true` if `path` is claimed by a running or kept job.
    #[cfg(test)]
    fn is_taken(&self, path: &Path) -> bool {
        self.lock().taken.contains(&key(path))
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
    /// Overwrite-original replacing its own input: the one case where a
    /// protected input may be replaced.
    pub own_input: bool,
    reservation: Reservation,
}

impl Picked {
    /// The output is in place: keep its name claimed for the batch.
    pub fn keep(self) {
        self.reservation.keep(&self.path);
    }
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
    /// The overwrite policy would replace a folder.
    Folder(PathBuf),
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
        if let Some(r) = reservations.try_take(&path, true) {
            return Ok(Picked {
                path,
                replace: Replace::Yes,
                counter: 1,
                own_input: true,
                reservation: r,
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
                return match reservations.try_take(&path, false) {
                    Some(r) => Ok(Picked {
                        path,
                        replace: Replace::No,
                        counter,
                        own_input: false,
                        reservation: r,
                    }),
                    None => Err(NoPick::Skip(path)),
                };
            }
            Conflict::Overwrite if counter == 1 => {
                if fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
                    return Err(NoPick::Folder(path));
                }
                // Replace what is on disk, but never another job's output or
                // an input: then fall through to a counter.
                if let Some(r) = reservations.try_take(&path, false) {
                    return Ok(Picked {
                        path,
                        replace: Replace::Yes,
                        counter,
                        own_input: false,
                        reservation: r,
                    });
                }
            }
            Conflict::Overwrite | Conflict::RenameWithCounter => {
                if on_disk {
                    continue;
                }
                if let Some(r) = reservations.try_take(&path, false) {
                    return Ok(Picked {
                        path,
                        replace: Replace::No,
                        counter,
                        own_input: false,
                        reservation: r,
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
        // Every output extension is a supported input extension, which the
        // journal sweep checks (`journal::is_temp_file_name`).
        let ext = if ext.is_empty() { "flac" } else { ext };
        for attempt in 1..=100u32 {
            let id = if attempt == 1 {
                job_id.to_string()
            } else {
                format!("{job_id}-{attempt}")
            };
            let path = dir.join(format!(".{stem}.loudnorm-{id}.partial.{ext}"));
            // Journal first, so a crash right after creating the file still
            // leaves it listed. `false` means the entry was already there:
            // it belongs to a live temp of this run (a correction's first
            // encode), which must stay journaled.
            let added = journal.as_ref().is_some_and(|j| j.add_temp(&path));
            let unjournal = || {
                if added && let Some(j) = &journal {
                    j.remove_temp(&path);
                }
            };
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => {
                    return Ok(Self {
                        path,
                        journal,
                        done: false,
                    });
                }
                // Not ours to reuse or delete: try the next name.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => unjournal(),
                Err(e) => {
                    unjournal();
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

    /// A symlink at the output name, overwrite policy: the first job's
    /// output replaces the link, so the name now resolves to itself, not
    /// to the link's target. It must still be claimed, so a second job of
    /// the batch with the same name gets "(2)" instead of overwriting it.
    #[cfg(unix)]
    #[test]
    fn a_kept_output_is_claimed_under_its_name_after_the_rename() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere.flac");
        fs::write(&elsewhere, b"target").unwrap();
        let r = Arc::new(Reservations::default());
        let s = spec(dir.path(), Conflict::Overwrite);
        std::os::unix::fs::symlink(&elsewhere, s.path(1)).unwrap();
        let first = pick(&r, &s, 1).unwrap();
        assert_eq!(first.path, s.path(1));
        // The rename: the output replaces the link.
        fs::remove_file(s.path(1)).unwrap();
        fs::write(s.path(1), b"first output").unwrap();
        first.keep();
        let second = pick(&r, &s, 1).unwrap();
        assert_eq!(
            second.path,
            s.path(2),
            "the first output is not overwritten"
        );
        drop(second);
        // Released with the batch.
        r.release_batch();
        assert!(!r.is_taken(&s.path(1)));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn reservations_ignore_case_where_the_os_does() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(Reservations::default());
        let _a = r.try_take(&dir.path().join("A.flac"), false).unwrap();
        assert!(r.try_take(&dir.path().join("a.FLAC"), false).is_none());
    }

    #[test]
    fn kept_outputs_and_protected_inputs_block_until_the_batch_ends() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(Reservations::default());
        let s = spec(dir.path(), Conflict::Overwrite);
        // A finished job's output stays claimed.
        let first = pick(&r, &s, 1).unwrap();
        fs::write(&first.path, b"first").unwrap();
        first.keep();
        let second = pick(&r, &s, 1).unwrap();
        assert_eq!(
            second.path,
            s.path(2),
            "never overwrites the batch's own output"
        );
        drop(second);
        // A protected input is never overwritten, even under "overwrite".
        r.release_batch();
        r.protect(&s.path(1));
        let third = pick(&r, &s, 1).unwrap();
        assert_eq!(third.path, s.path(2));
        drop(third);
        r.release_batch();
        assert_eq!(pick(&r, &s, 1).unwrap().path, s.path(1));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_input_protects_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(Reservations::default());
        let s = spec(dir.path(), Conflict::Overwrite);
        fs::write(s.path(1), b"real input").unwrap();
        let link = dir.path().join("a.wav");
        std::os::unix::fs::symlink(s.path(1), &link).unwrap();
        r.protect(&link);
        assert_eq!(pick(&r, &s, 1).unwrap().path, s.path(2));
    }

    #[test]
    fn a_folder_at_the_output_name() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(Reservations::default());
        fs::create_dir(spec(dir.path(), Conflict::Overwrite).path(1)).unwrap();
        assert!(matches!(
            pick(&r, &spec(dir.path(), Conflict::Overwrite), 1),
            Err(NoPick::Folder(_))
        ));
        let p = pick(&r, &spec(dir.path(), Conflict::RenameWithCounter), 1).unwrap();
        assert_eq!(p.counter, 2);
        assert!(matches!(
            pick(&r, &spec(dir.path(), Conflict::Skip), 1),
            Err(NoPick::Skip(_))
        ));
    }

    #[test]
    fn a_second_temp_keeps_the_first_journaled() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let j = Journal::open_at(data.path().join("journal.json"));
        let first =
            TempOutput::create(dir.path(), "x".as_ref(), 7, "mp3", Some(j.clone())).unwrap();
        let second =
            TempOutput::create(dir.path(), "x".as_ref(), 7, "mp3", Some(j.clone())).unwrap();
        assert_ne!(first.path(), second.path());
        let mut listed = j.temp_files();
        listed.sort();
        let mut want = vec![first.path().to_owned(), second.path().to_owned()];
        want.sort();
        assert_eq!(listed, want, "both live temps are journaled");
        drop(second);
        assert_eq!(j.temp_files(), [first.path().to_owned()]);
        drop(first);
        assert!(j.temp_files().is_empty());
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
