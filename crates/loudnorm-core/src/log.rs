//! The local log (handoff decision 10, P6).
//!
//! **Where.** [`init`] installs a [`tracing`] subscriber that writes every
//! event twice: to stderr (as before, for terminals and the end-to-end
//! scripts) and to a size-capped file in the app's data directory,
//! `logs/loudnorm.log`. When the file would pass [`MAX_FILE_BYTES`] it
//! becomes `loudnorm.1.log` (replacing the previous one) and a new file
//! starts, so the log never takes more than about 2 × 1 MB.
//!
//! Records of the [`log`](https://docs.rs/log) crate (the app and GPUI use
//! it) are forwarded to the same subscriber.
//!
//! **What.** The app logs its version, OS and architecture
//! ([`startup_line`]), the engine version and launch check, the renderer,
//! every failure with its kind, message and full detail, engine-broken
//! events and the journal sweep.
//!
//! **Privacy.** File *contents* are never logged. Paths are, since the log
//! stays on the machine. The engine's own output can quote a file's tags
//! (`title : …` under `Metadata:`); [`redact_detail`] removes those values
//! before a detail is logged.
//!
//! The module lives in the core, not the app: it has no UI dependency, it is
//! unit-tested without a window, and the core's own messages (the journal
//! sweep) go through it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::prelude::*;

/// The current log file's name in the log folder.
pub const FILE_NAME: &str = "loudnorm.log";
/// The previous log file's name.
pub const OLD_FILE_NAME: &str = "loudnorm.1.log";
/// The size at which the log file is rotated.
pub const MAX_FILE_BYTES: u64 = 1_000_000;

/// The log folder inside the app data directory.
pub fn dir_in(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

/// A size-capped log file: at most [`MAX_FILE_BYTES`] (plus one line) in
/// the current file and as much in the previous one. Writes never fail
/// towards the caller; a log that cannot be written is skipped.
#[derive(Debug, Clone)]
pub struct LogFile {
    inner: Arc<Mutex<State>>,
}

#[derive(Debug)]
struct State {
    dir: PathBuf,
    max: u64,
    file: Option<File>,
    written: u64,
}

impl LogFile {
    /// Opens (appending) `dir/loudnorm.log`, creating `dir`.
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::with_max(dir, MAX_FILE_BYTES)
    }

    /// As [`LogFile::open`], rotating at `max` bytes (tests).
    pub fn with_max(dir: &Path, max: u64) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(FILE_NAME);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata().map_or(0, |m| m.len());
        Ok(Self {
            inner: Arc::new(Mutex::new(State {
                dir: dir.to_owned(),
                max,
                file: Some(file),
                written,
            })),
        })
    }

    /// The current log file.
    pub fn path(&self) -> PathBuf {
        self.lock().dir.join(FILE_NAME)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn rotate(&mut self) {
        // Closed first: Windows cannot rename an open file.
        self.file = None;
        let current = self.dir.join(FILE_NAME);
        let _ = fs::rename(&current, self.dir.join(OLD_FILE_NAME));
        self.file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&current)
            .ok();
        self.written = 0;
    }
}

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut st = self.lock();
        if st.written > 0 && st.written + buf.len() as u64 > st.max {
            st.rotate();
        }
        if let Some(f) = st.file.as_mut()
            && f.write_all(buf).is_ok()
        {
            st.written += buf.len() as u64;
        }
        // Never an error: logging must not disturb the app.
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(f) = self.lock().file.as_mut() {
            let _ = f.flush();
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = LogFile;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// What the subscriber keeps: `info` and up from our crates, `warn` and up
/// from everything else (GPUI is chatty at `info`). `LOUDNORM_LOG=debug`
/// adds our `debug` events (per-file progress) to stderr only.
fn filter(ours: Level) -> Targets {
    Targets::new()
        .with_target("loudnorm", ours)
        .with_target("loudnorm_core", ours)
        .with_target("loudnorm_app", ours)
        .with_target("loudnorm_live", ours)
        .with_default(Level::WARN)
}

/// Installs the global subscriber: stderr, plus the log file in `dir` if
/// given and writable. Returns the log file's path, or `None` if there is
/// none (no data directory, or it is not writable: the app still runs).
/// Call once, first thing at launch; later calls do nothing.
pub fn init(dir: Option<&Path>) -> Option<PathBuf> {
    let stderr_level = match std::env::var("LOUDNORM_LOG").as_deref() {
        Ok("debug") => Level::DEBUG,
        _ => Level::INFO,
    };
    let file = dir.and_then(|d| LogFile::open(d).ok());
    let path = file.as_ref().map(LogFile::path);
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_filter(filter(stderr_level));
    let to_file = file.map(|f| {
        tracing_subscriber::fmt::layer()
            .with_writer(f)
            .with_ansi(false)
            .with_filter(filter(Level::INFO))
    });
    let installed = tracing_subscriber::registry()
        .with(stderr)
        .with(to_file)
        .try_init()
        .is_ok();
    installed.then_some(path).flatten()
}

/// "Loudnorm 0.1.0 on Ubuntu 24.04 (Linux 6.8.0), x86_64": the first line
/// of every run.
pub fn startup_line(app_version: &str) -> String {
    let os = sysinfo::System::long_os_version().unwrap_or_else(|_| std::env::consts::OS.into());
    let kernel = sysinfo::System::kernel_version().unwrap_or_else(|_| String::new());
    format!(
        "Loudnorm {app_version} on {os} (kernel {kernel}), {}",
        std::env::consts::ARCH
    )
}

/// An engine error detail with the values of the file's tags removed.
///
/// FFmpeg lists a file's tags under a `Metadata:` line, one indented
/// `key : value` per tag (titles, artists, comments, lyrics), and a value
/// with several lines continues on indented `: more` lines. Those are file
/// contents. The detail is only the end of the engine's output, which can
/// start in the middle of such a list, so tag lines are recognised by
/// their own shape, header or not: every indented `key : value` line loses
/// its value, and every indented `: …` continuation line its text.
/// Everything else (paths, `Duration:`, stream lines, errors, loudnorm's
/// JSON) is kept.
pub fn redact_detail(detail: &str) -> String {
    let mut out = String::with_capacity(detail.len());
    for line in detail.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let ending = &line[body.len()..];
        let trimmed = body.trim_start();
        let indent = &body[..body.len() - trimmed.len()];
        if indent.is_empty() {
            out.push_str(line);
            continue;
        }
        if trimmed == ":" || trimmed.starts_with(": ") {
            out.push_str(indent);
            out.push_str(": [redacted]");
            out.push_str(ending);
            continue;
        }
        match trimmed.split_once(" : ") {
            Some((key, _)) if !key.trim().is_empty() && !key.starts_with('"') => {
                out.push_str(indent);
                out.push_str(key);
                out.push_str(" : [redacted]");
                out.push_str(ending);
            }
            _ => out.push_str(line),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_rotates_and_stays_capped() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = LogFile::with_max(dir.path(), 100).unwrap();
        for i in 0..50 {
            // One write per line, as the subscriber does.
            log.write_all(format!("line {i:03} ............................\n").as_bytes())
                .unwrap();
        }
        log.flush().unwrap();
        let current = fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        let old = fs::read_to_string(dir.path().join(OLD_FILE_NAME)).unwrap();
        assert!(current.len() <= 100, "{}", current.len());
        assert!(old.len() <= 100, "{}", old.len());
        assert!(current.contains("line 049"));
        assert!(!current.contains("line 000"), "old lines rotated out");
        // Two files at most.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        // Lines are never split across files.
        for text in [&current, &old] {
            assert!(text.lines().all(|l| l.starts_with("line ")), "{text}");
        }
    }

    #[test]
    fn reopening_appends_and_keeps_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut log = LogFile::with_max(dir.path(), 60).unwrap();
            log.write_all(b"first run ...................\n").unwrap();
        }
        let mut log = LogFile::with_max(dir.path(), 60).unwrap();
        log.write_all(b"second run\n").unwrap();
        log.write_all(b"second run, more ............\n").unwrap();
        let current = fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        let old = fs::read_to_string(dir.path().join(OLD_FILE_NAME)).unwrap();
        assert!(old.starts_with("first run"), "{old}");
        assert!(current.len() <= 60);
    }

    #[test]
    fn an_unwritable_folder_is_reported_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        fs::write(&blocker, b"x").unwrap();
        assert!(LogFile::open(&blocker.join("logs")).is_err());
    }

    #[test]
    fn tag_values_are_redacted() {
        let detail = "\
Input #0, mp3, from '/music/My Song.mp3':
  Metadata:
    title           : Secret title
    artist          : Someone
    comment         : line one
                    : line two
  Duration: 00:03:00.00, start: 0.000000, bitrate: 192 kb/s
  Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 192 kb/s
    Metadata:
      encoder         : LAME3.100
[mp3float @ 0x1] Header missing
";
        let r = redact_detail(detail);
        assert!(!r.contains("Secret title"), "{r}");
        assert!(!r.contains("Someone"));
        assert!(!r.contains("line two"));
        assert!(!r.contains("LAME3.100"));
        assert!(r.contains("title           : [redacted]"), "{r}");
        assert!(r.contains("/music/My Song.mp3"), "paths are kept");
        assert!(r.contains("Duration: 00:03:00.00"));
        assert!(r.contains("Stream #0:0: Audio: mp3"));
        assert!(r.contains("Header missing"));
        assert_eq!(r.lines().count(), detail.lines().count());
        // loudnorm's JSON is kept.
        let json = "{\n\t\"input_i\" : \"-23.04\",\n}\n";
        assert_eq!(redact_detail(json), json);
        // Nothing to redact: unchanged.
        let plain = "measure failed (exit code Some(1)):\nInvalid data\n";
        assert_eq!(redact_detail(plain), plain);
    }

    /// The P6 review case: the kept 64 KB of stderr starts in the middle of
    /// a 42 KB lyrics tag, so no `Metadata:` header is in sight.
    #[test]
    fn a_tag_cut_off_from_its_header_is_redacted_too() {
        let mut detail = String::new();
        for i in 0..100 {
            detail.push_str(&format!("                      : secret lyric line {i}\n"));
        }
        detail.push_str("    comment         : secret comment\n");
        detail.push_str("  Duration: 00:03:00.00, start: 0.000000, bitrate: 192 kb/s\n");
        detail.push_str("  Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 192 kb/s\n");
        detail.push_str("[mp3float @ 0x1] Header missing\n");
        let r = redact_detail(&detail);
        assert!(!r.contains("secret"), "{r}");
        assert_eq!(r.matches(": [redacted]").count(), 101);
        assert!(r.contains("Duration: 00:03:00.00"));
        assert!(r.contains("Stream #0:0: Audio: mp3"));
        assert!(r.contains("Header missing"));
    }

    #[test]
    fn startup_line_names_the_platform() {
        let line = startup_line("9.9.9");
        assert!(line.starts_with("Loudnorm 9.9.9 on "), "{line}");
        assert!(line.ends_with(std::env::consts::ARCH));
    }

    #[test]
    fn filter_enables_loudnorm_live_at_configured_level() {
        let info = filter(Level::INFO);
        assert!(info.would_enable("loudnorm_live::player", &Level::INFO));
        assert!(info.would_enable("loudnorm_live::import", &Level::WARN));
        assert!(!info.would_enable("loudnorm_live::player", &Level::DEBUG));
        assert!(!info.would_enable("gpui::window", &Level::INFO));
        assert!(info.would_enable("gpui::window", &Level::WARN));

        let debug = filter(Level::DEBUG);
        assert!(debug.would_enable("loudnorm_live::player", &Level::DEBUG));
    }
}
