//! The crash journal (D-07, build plan §4).
//!
//! While the app runs, `journal.json` lists every temp output file the
//! pipeline may leave behind and every engine process it has running. Entries
//! are added before the work starts and removed when it ends, and the file is
//! rewritten atomically on each change, like the settings file.
//!
//! If the app is force-quit, the next launch calls [`sweep`]: it kills listed
//! processes that are still alive **and** run the bundled ffmpeg (so a reused
//! PID is never touched), deletes the listed temp files, then clears the
//! journal. This covers macOS, which has no kill-on-parent-death mechanism,
//! and partial files on every OS.
//!
//! **Only files listed in the journal are ever deleted**, and only if their
//! name has the pipeline's temp-file shape. Nothing is globbed.
//!
//! The journal path is injected (the app passes its data directory), so
//! tests never touch a real user's journal.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::engine::{SpawnKind, SpawnObserver};
use crate::instance::InstanceLock;

/// The journal's file name inside the app data directory.
pub const FILE_NAME: &str = "journal.json";

const VERSION: u32 = 1;

/// A journal larger than this is not ours; it is discarded unread.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// How long [`sweep`] waits for each killed process to go away.
const KILL_WAIT: Duration = Duration::from_secs(3);

/// A path in the journal. Valid Unicode is stored as text; anything else
/// (Linux allows any bytes in file names) as its raw bytes or UTF-16 units,
/// so every path round-trips exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum StoredPath {
    Text(String),
    Raw { raw: Vec<u32> },
}

impl StoredPath {
    fn from_path(p: &Path) -> Self {
        if let Some(s) = p.to_str() {
            return Self::Text(s.to_owned());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Self::Raw {
                raw: p
                    .as_os_str()
                    .as_bytes()
                    .iter()
                    .map(|&b| u32::from(b))
                    .collect(),
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Self::Raw {
                raw: p.as_os_str().encode_wide().map(u32::from).collect(),
            }
        }
    }

    fn to_path(&self) -> Option<PathBuf> {
        match self {
            Self::Text(s) => Some(PathBuf::from(s)),
            #[cfg(unix)]
            Self::Raw { raw } => {
                use std::os::unix::ffi::OsStringExt;
                let bytes: Option<Vec<u8>> = raw.iter().map(|&u| u8::try_from(u).ok()).collect();
                Some(std::ffi::OsString::from_vec(bytes?).into())
            }
            #[cfg(windows)]
            Self::Raw { raw } => {
                use std::os::windows::ffi::OsStringExt;
                let wide: Option<Vec<u16>> = raw.iter().map(|&u| u16::try_from(u).ok()).collect();
                Some(std::ffi::OsString::from_wide(&wide?).into())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ProcessEntry {
    pid: u32,
    exe: StoredPath,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    processes: Vec<ProcessEntry>,
    #[serde(default)]
    temp_files: Vec<StoredPath>,
}

impl State {
    fn is_empty(&self) -> bool {
        self.processes.is_empty() && self.temp_files.is_empty()
    }
}

/// The running app's journal. Cheap to share: hold it in an [`Arc`] and pass
/// it as the engine's [`SpawnObserver`].
///
/// Writes are best-effort: if the journal cannot be written (for example the
/// data directory is read-only), processing still goes on, and the error is
/// kept in [`Journal::last_error`] for the log.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    state: Mutex<State>,
    last_error: Mutex<Option<String>>,
}

impl Journal {
    /// Opens the journal at `path`. Entries already in it (from a run that
    /// was not swept) are kept, so they are not lost before a [`sweep`].
    ///
    /// Needs the [`InstanceLock`]: a journal shared by two running copies
    /// would let one's sweep harm the other. The app normally uses
    /// [`InstanceLock::recover`], which sweeps first.
    pub fn open(_lock: &InstanceLock, path: impl Into<PathBuf>) -> Arc<Self> {
        Self::open_at(path)
    }

    pub(crate) fn open_at(path: impl Into<PathBuf>) -> Arc<Self> {
        let path = path.into();
        let (state, problems) = read(&path).unwrap_or_default();
        Arc::new(Self {
            path,
            state: Mutex::new(state),
            last_error: Mutex::new((!problems.is_empty()).then(|| problems.join("; "))),
        })
    }

    /// The journal file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The last write error, if any.
    pub fn last_error(&self) -> Option<String> {
        lock(&self.last_error).clone()
    }

    /// Records a temp file before it is created.
    ///
    /// The path is stored absolute (a relative one is resolved against the
    /// current directory now, so a later sweep finds the same file). Returns
    /// `false` if it was already listed: then the entry belongs to someone
    /// else (a live temp of this run), and the caller must not remove it.
    pub fn add_temp(&self, temp: &Path) -> bool {
        let entry = StoredPath::from_path(&absolute(temp));
        let mut added = false;
        self.update(|s| {
            if !s.temp_files.contains(&entry) {
                s.temp_files.push(entry);
                added = true;
            }
        });
        added
    }

    /// Forgets a temp file once it has been renamed into place or deleted.
    pub fn remove_temp(&self, temp: &Path) {
        let entry = StoredPath::from_path(&absolute(temp));
        self.update(|s| s.temp_files.retain(|t| *t != entry));
    }

    /// Records a running engine process.
    pub fn add_process(&self, pid: u32, exe: &Path) {
        self.update(|s| {
            s.processes.retain(|p| p.pid != pid);
            s.processes.push(ProcessEntry {
                pid,
                exe: StoredPath::from_path(exe),
            });
        });
    }

    /// Forgets an engine process that has ended.
    pub fn remove_process(&self, pid: u32) {
        self.update(|s| s.processes.retain(|p| p.pid != pid));
    }

    /// The temp files currently listed (for tests and the log).
    pub fn temp_files(&self) -> Vec<PathBuf> {
        lock(&self.state)
            .temp_files
            .iter()
            .filter_map(StoredPath::to_path)
            .collect()
    }

    /// The PIDs currently listed (for tests and the log).
    pub fn pids(&self) -> Vec<u32> {
        lock(&self.state).processes.iter().map(|p| p.pid).collect()
    }

    fn update(&self, f: impl FnOnce(&mut State)) {
        let mut state = lock(&self.state);
        let before = state.clone();
        f(&mut state);
        if *state == before {
            return;
        }
        state.version = VERSION;
        let result = if state.is_empty() {
            remove_if_exists(&self.path)
        } else {
            write_atomically(&self.path, &state)
        };
        if let Err(e) = result {
            *lock(&self.last_error) = Some(format!("{}: {e}", self.path.display()));
        }
    }
}

impl SpawnObserver for Journal {
    fn started(&self, pid: u32, exe: &Path, _kind: SpawnKind) {
        self.add_process(pid, exe);
    }

    fn ended(&self, pid: u32, _exe: &Path, _kind: SpawnKind) {
        self.remove_process(pid);
    }
}

/// A poisoned lock still holds valid data here (every update is a whole
/// replacement), so recover it instead of panicking in a drop guard.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `path` made absolute against the current directory (unchanged if that
/// fails or it already is).
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

/// Reads the journal. Each entry is parsed on its own, so one damaged entry
/// does not discard the others; the damaged ones are described in the
/// returned problems. `None` if the file is missing, too large or not a JSON
/// object at all.
fn read(path: &Path) -> Option<(State, Vec<String>)> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let serde_json::Value::Object(map) = serde_json::from_slice(&bytes).ok()? else {
        return None;
    };
    let mut problems = Vec::new();
    let mut state = State {
        version: map
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(VERSION),
        ..State::default()
    };
    let list = |key: &str| -> Vec<serde_json::Value> {
        match map.get(key) {
            Some(serde_json::Value::Array(a)) => a.clone(),
            _ => Vec::new(),
        }
    };
    for v in list("processes") {
        match serde_json::from_value::<ProcessEntry>(v.clone()) {
            Ok(p) => state.processes.push(p),
            Err(e) => problems.push(format!("journal process entry {v}: {e}")),
        }
    }
    for v in list("temp_files") {
        match serde_json::from_value::<StoredPath>(v.clone()) {
            Ok(p) => state.temp_files.push(p),
            Err(e) => problems.push(format!("journal temp entry {v}: {e}")),
        }
    }
    Some((state, problems))
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn write_atomically(path: &Path, state: &State) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

/// What [`sweep`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// PIDs of leftover engine processes that were killed.
    pub killed: Vec<u32>,
    /// Listed PIDs left alone: gone already, or not the bundled ffmpeg.
    pub ignored_pids: Vec<u32>,
    /// Engine processes not in the journal whose app is gone (their PID
    /// was never journaled: see [`crate::engine::OWNER_ENV`]), killed.
    pub orphans: Vec<u32>,
    /// Temp files deleted.
    pub deleted: Vec<PathBuf>,
    /// Listed files left alone: already gone, or not shaped like a temp file.
    pub ignored_files: Vec<PathBuf>,
    /// Problems worth logging (a process that would not die, a file that
    /// could not be deleted).
    pub errors: Vec<String>,
}

/// `true` if `path`'s file name looks like a pipeline temp file:
/// `.<stem>.loudnorm-<id>.partial.<ext>` (see the pipeline module).
///
/// Exactly: a leading dot, a non-empty stem, `.loudnorm-`, the job id in
/// digits with an optional `-<digits>` retry counter, `.partial.`, and a
/// supported audio extension (any case). The path must be absolute.
pub fn is_temp_file_name(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some((before, ext)) = rest.rsplit_once(".partial.") else {
        return false;
    };
    let ext_ok = crate::pipeline::SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str());
    let Some((stem, id)) = before.rsplit_once(".loudnorm-") else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let id_ok = match id.split_once('-') {
        Some((job, retry)) => digits(job) && digits(retry),
        None => digits(id),
    };
    ext_ok && id_ok && !stem.is_empty()
}

/// Cleans up after a run that did not exit normally. Call at launch, before
/// opening the journal for this run.
///
/// Kills each listed process that is still alive and whose executable is
/// `bundled_ffmpeg`, and every other `bundled_ffmpeg` process whose owning
/// app (its [`crate::engine::OWNER_ENV`]) is no longer running. Then
/// deletes each listed temp file, then removes the journal. A missing journal is a clean previous run; an unreadable one is
/// removed (there is nothing it could safely tell us).
///
/// Needs the [`InstanceLock`], so it can never run while another copy of
/// the app is using the journal (it would kill that copy's engines). The
/// app normally uses [`InstanceLock::recover`].
pub fn sweep(_lock: &InstanceLock, path: &Path, bundled_ffmpeg: &Path) -> SweepReport {
    sweep_at(path, bundled_ffmpeg)
}

pub(crate) fn sweep_at(path: &Path, bundled_ffmpeg: &Path) -> SweepReport {
    let mut report = SweepReport::default();
    let bundled = fs::canonicalize(bundled_ffmpeg).unwrap_or_else(|_| bundled_ffmpeg.to_owned());
    let Some((state, problems)) = read(path) else {
        kill_orphans(&bundled, &mut report);
        if let Err(e) = remove_if_exists(path) {
            report.errors.push(format!("{}: {e}", path.display()));
        }
        return report;
    };

    report.errors.extend(problems);
    for entry in &state.processes {
        match kill_if_bundled(entry.pid, &bundled) {
            Ok(true) => report.killed.push(entry.pid),
            Ok(false) => report.ignored_pids.push(entry.pid),
            Err(e) => report.errors.push(e),
        }
    }
    kill_orphans(&bundled, &mut report);

    // Processes are dead now, so their files are no longer open (Windows
    // cannot delete open files).
    for temp in state.temp_files.iter().filter_map(StoredPath::to_path) {
        if !is_temp_file_name(&temp) {
            report.ignored_files.push(temp);
            continue;
        }
        match fs::remove_file(&temp) {
            Ok(()) => report.deleted.push(temp),
            Err(e) if e.kind() == io::ErrorKind::NotFound => report.ignored_files.push(temp),
            Err(e) => report.errors.push(format!("{}: {e}", temp.display())),
        }
    }

    if let Err(e) = remove_if_exists(path) {
        report.errors.push(format!("{}: {e}", path.display()));
    }
    report
}

/// Kills every process running `bundled` (canonical path) whose owning app,
/// named by [`crate::engine::OWNER_ENV`] in its environment, is gone: that
/// PID is not running, is a zombie (dead, not yet reaped), or is a newer
/// process than the engine (the PID was reused). Processes without the variable (someone running the bundled
/// ffmpeg by hand) and those of a live app are left alone.
fn kill_orphans(bundled: &Path, report: &mut SweepReport) {
    use sysinfo::{ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

    let Ok(mut sys) = System::new() else {
        return;
    };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let candidates: Vec<sysinfo::Pid> = sys
        .processes()
        .iter()
        .filter(|(_, p)| {
            p.thread_kind().is_none()
                && p.status() != ProcessStatus::Zombie
                && p.exe().is_some_and(|exe| {
                    fs::canonicalize(exe).unwrap_or_else(|_| exe.to_owned()) == bundled
                })
        })
        .map(|(&pid, _)| pid)
        .collect();
    if candidates.is_empty() {
        return;
    }
    // The environment only for the few that run our ffmpeg.
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&candidates),
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_environ(UpdateKind::Always),
    );
    let me = std::process::id();
    let owner_of = |p: &sysinfo::Process| -> Option<u32> {
        let prefix = format!("{}=", crate::engine::OWNER_ENV);
        p.environ()
            .iter()
            .find_map(|v| v.to_str()?.strip_prefix(&prefix)?.parse().ok())
    };
    for pid in candidates {
        let Some(process) = sys.process(pid) else {
            continue;
        };
        let Some(owner) = owner_of(process) else {
            continue;
        };
        if owner == me || report.killed.contains(&pid.as_u32()) {
            continue;
        }
        let owner_alive = sys.process(sysinfo::Pid::from_u32(owner)).is_some_and(|o| {
            o.status() != ProcessStatus::Zombie && o.start_time() <= process.start_time()
        });
        let owner_alive = owner_alive || {
            // Not refreshed above unless it also runs ffmpeg: look it up.
            let mut one = System::new().ok();
            one.as_mut().is_some_and(|s| {
                let opid = sysinfo::Pid::from_u32(owner);
                s.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[opid]),
                    true,
                    ProcessRefreshKind::nothing(),
                );
                s.process(opid).is_some_and(|o| {
                    o.status() != ProcessStatus::Zombie && o.start_time() <= process.start_time()
                })
            })
        };
        if owner_alive {
            continue;
        }
        match kill_if_bundled(pid.as_u32(), bundled) {
            Ok(true) => report.orphans.push(pid.as_u32()),
            Ok(false) => {}
            Err(e) => report.errors.push(e),
        }
    }
}

/// Kills `pid` if it is alive and runs `bundled` (canonical path). `Ok(true)`
/// if it was killed and is gone.
fn kill_if_bundled(pid: u32, bundled: &Path) -> Result<bool, String> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

    let spid = Pid::from_u32(pid);
    let mut sys = System::new().map_err(|e| format!("sysinfo: {e}"))?;
    let refresh = |sys: &mut System| {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[spid]),
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );
    };
    refresh(&mut sys);
    let Some(process) = sys.process(spid) else {
        return Ok(false);
    };
    if process.status() == ProcessStatus::Zombie {
        return Ok(false);
    }
    let Some(exe) = process.exe() else {
        return Ok(false);
    };
    let exe = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_owned());
    if exe != bundled {
        return Ok(false);
    }
    // A process that is already exiting refuses the kill (Windows answers
    // "access denied" while it terminates, for example when the Job Object
    // of its dead app is closing): wait for it to go either way.
    let sent = process.kill();
    let deadline = Instant::now() + KILL_WAIT;
    loop {
        refresh(&mut sys);
        match sys.process(spid) {
            None => return Ok(sent),
            Some(p) if p.status() == ProcessStatus::Zombie => return Ok(sent),
            Some(_) if Instant::now() > deadline => {
                return Err(if sent {
                    format!("engine process {pid} did not exit after kill")
                } else {
                    format!("could not kill engine process {pid}")
                });
            }
            Some(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip_and_an_empty_journal_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join(FILE_NAME);
        let j = Journal::open_at(&path);
        let temp = dir.path().join(".a b.loudnorm-1.partial.wav");
        j.add_temp(&temp);
        j.add_process(42, Path::new("/x/ffmpeg"));
        assert!(path.is_file());
        let again = Journal::open_at(&path);
        assert_eq!(again.temp_files(), std::slice::from_ref(&temp));
        assert_eq!(again.pids(), [42]);
        j.remove_process(42);
        j.remove_temp(&temp);
        assert!(!path.exists(), "an empty journal leaves no file");
        assert_eq!(j.last_error(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_paths_round_trip() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let name = std::ffi::OsStr::from_bytes(b".caf\xe9.loudnorm-1.partial.wav");
        let temp = dir.path().join(name);
        Journal::open_at(&path).add_temp(&temp);
        assert_eq!(Journal::open_at(&path).temp_files(), [temp]);
    }

    #[test]
    fn sweep_deletes_only_listed_temp_shaped_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let listed = dir.path().join(".song.loudnorm-3.partial.mp3");
        let unlisted = dir.path().join(".other.loudnorm-4.partial.mp3");
        let not_temp = dir.path().join("precious.wav");
        for f in [&listed, &unlisted, &not_temp] {
            fs::write(f, b"x").unwrap();
        }
        let j = Journal::open_at(&path);
        j.add_temp(&listed);
        j.add_temp(&not_temp);
        j.add_temp(&dir.path().join(".gone.loudnorm-5.partial.wav"));
        drop(j);

        let r = sweep_at(&path, Path::new("/nonexistent/ffmpeg"));
        assert_eq!(r.deleted, std::slice::from_ref(&listed));
        assert!(!listed.exists());
        assert!(unlisted.exists(), "unlisted files are never touched");
        assert!(
            not_temp.exists(),
            "files not shaped like temp files are kept"
        );
        assert!(!path.exists(), "the journal is cleared");
        assert!(r.errors.is_empty(), "{:?}", r.errors);
    }

    #[test]
    fn sweep_never_kills_other_programs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let j = Journal::open_at(&path);
        // This test process is alive but is not the bundled ffmpeg.
        j.add_process(std::process::id(), Path::new("/x/ffmpeg"));
        drop(j);
        let r = sweep_at(&path, Path::new("/nonexistent/ffmpeg"));
        assert_eq!(r.killed, Vec::<u32>::new());
        assert_eq!(r.ignored_pids, [std::process::id()]);
    }

    /// The owner sweep (P6 review): a bundled-engine process whose app is
    /// dead or a zombie is killed; one whose app lives, one without the
    /// variable, and one running another program are left alone.
    #[cfg(unix)]
    #[test]
    fn orphaned_engines_are_found_by_their_owner() {
        use std::process::{Child, Command};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let sleep = crate::engine::exe::resolve_program(Path::new("sleep")).unwrap();
        let bundled = dir.path().join("ffmpeg");
        let other = dir.path().join("other-tool");
        fs::copy(&sleep, &bundled).unwrap();
        fs::copy(&sleep, &other).unwrap();

        let mut dead = Command::new("true").spawn().unwrap();
        dead.wait().unwrap();
        // Exits at once and is never reaped: a zombie.
        let mut zombie = Command::new("true").spawn().unwrap();
        let mut live = Command::new(&sleep).arg("30").spawn().unwrap();
        let engine = |exe: &Path, owner: Option<u32>| -> Child {
            let mut c = Command::new(exe);
            c.arg("30");
            match owner {
                Some(o) => c.env(crate::engine::OWNER_ENV, o.to_string()),
                None => c.env_remove(crate::engine::OWNER_ENV),
            };
            c.spawn().unwrap()
        };
        let mut dead_owner = engine(&bundled, Some(dead.id()));
        let mut zombie_owner = engine(&bundled, Some(zombie.id()));
        let mut live_owner = engine(&bundled, Some(live.id()));
        let mut no_owner = engine(&bundled, None);
        let mut other_exe = engine(&other, Some(dead.id()));
        std::thread::sleep(Duration::from_millis(300));

        let r = sweep_at(&dir.path().join(FILE_NAME), &bundled);
        let mut orphans = r.orphans.clone();
        orphans.sort_unstable();
        let mut expected = vec![dead_owner.id(), zombie_owner.id()];
        expected.sort_unstable();
        assert_eq!(orphans, expected, "{r:?}");
        assert!(r.errors.is_empty(), "{r:?}");
        assert!(dead_owner.try_wait().unwrap().is_some(), "killed");
        assert!(zombie_owner.try_wait().unwrap().is_some(), "killed");
        for c in [&mut live_owner, &mut no_owner, &mut other_exe] {
            assert!(c.try_wait().unwrap().is_none(), "left alone");
        }
        for c in [&mut live_owner, &mut no_owner, &mut other_exe, &mut live] {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = zombie.wait();
    }

    #[test]
    fn corrupt_or_missing_journals_are_harmless() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert_eq!(sweep_at(&path, Path::new("ffmpeg")), SweepReport::default());
        fs::write(&path, b"{not json").unwrap();
        let r = sweep_at(&path, Path::new("ffmpeg"));
        assert!(r.deleted.is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn temp_name_shape_is_strict() {
        let dir = std::env::temp_dir();
        let ok = [
            ".a.loudnorm-1.partial.wav",
            ".a b.c.loudnorm-12-3.partial.MP3",
            ".日本.loudnorm-7.partial.flac",
        ];
        for n in ok {
            assert!(is_temp_file_name(&dir.join(n)), "{n}");
        }
        let bad = [
            "a.loudnorm-1.partial.wav",
            "..loudnorm-1.partial.wav",
            ".a.loudnorm-x.partial.wav",
            ".a.loudnorm-1-.partial.wav",
            ".a.loudnorm-1.partial.exe",
            ".a.loudnorm-1.partial.",
            ".a.loudnorm-1.partial.wav.bak",
            ".a.partial.wav",
        ];
        for n in bad {
            assert!(!is_temp_file_name(&dir.join(n)), "{n}");
        }
        assert!(
            !is_temp_file_name(Path::new(".a.loudnorm-1.partial.wav")),
            "relative"
        );
    }

    #[test]
    fn one_bad_entry_does_not_discard_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let good = dir.path().join(".a.loudnorm-1.partial.wav");
        fs::write(&good, b"x").unwrap();
        let json = serde_json::json!({
            "version": 1,
            "processes": [{"pid": "not a number"}, {"pid": 4_000_000_000u64, "exe": "/x"}],
            "temp_files": [42, good.to_str().unwrap(), {"raw": "nope"}],
        });
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let j = Journal::open_at(&path);
        assert_eq!(j.temp_files(), std::slice::from_ref(&good));
        assert!(j.last_error().unwrap().contains("journal"));
        drop(j);
        let r = sweep_at(&path, Path::new("/nonexistent/ffmpeg"));
        assert_eq!(r.deleted, [good]);
        assert_eq!(r.errors.len(), 3, "{:?}", r.errors);
    }

    #[test]
    fn relative_temp_paths_are_stored_absolute() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let j = Journal::open_at(&path);
        assert!(j.add_temp(Path::new(".a.loudnorm-1.partial.wav")));
        assert!(
            !j.add_temp(Path::new(".a.loudnorm-1.partial.wav")),
            "already listed"
        );
        let listed = j.temp_files();
        assert!(listed[0].is_absolute(), "{listed:?}");
        j.remove_temp(Path::new(".a.loudnorm-1.partial.wav"));
        assert!(j.temp_files().is_empty());
    }
}
