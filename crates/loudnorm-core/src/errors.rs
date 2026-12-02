//! Per-file failures and their plain-language messages (handoff §4.4).
//!
//! Every failure of one file becomes exactly one [`Failure`]: a
//! [`FailureKind`] (which decides the message and the offered [`Action`]) plus
//! the raw technical detail, shown only on request and written to the log.
//!
//! "Engine missing or broken" is not a row failure: the pipeline returns
//! [`crate::pipeline::FileOutcome::EngineBroken`] and the app replaces the drop
//! target (§4.4).

use std::fmt;
use std::io;
use std::path::Path;

use crate::engine::EngineError;

/// What went wrong with one file, from the user's point of view (§4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureKind {
    /// The input was moved or deleted after it was dropped.
    Missing,
    /// The input cannot be read: no permission, empty, corrupt, or no audio.
    Unreadable,
    /// The output folder does not exist, is read-only, or refuses writes.
    OutputNotWritable,
    /// The destination ran out of space, or would.
    DiskFull,
    /// Anything else.
    Other,
}

/// The control a failed row offers (§4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// A retry control.
    Retry,
    /// A control that opens the settings screen (to pick another folder).
    OpenSettings,
    /// A retry control plus the technical details.
    RetryWithDetails,
}

impl FailureKind {
    /// The one plain-language message for this kind (§4.4).
    pub fn message(self) -> &'static str {
        match self {
            Self::Missing => "File was moved or deleted",
            Self::Unreadable => "Can't read this file",
            Self::OutputNotWritable => "Can't write to output folder",
            Self::DiskFull => "Not enough disk space",
            Self::Other => "Processing failed",
        }
    }

    /// The control offered with the message (§4.4).
    pub fn action(self) -> Action {
        match self {
            Self::Missing | Self::Unreadable | Self::DiskFull => Action::Retry,
            Self::OutputNotWritable => Action::OpenSettings,
            Self::Other => Action::RetryWithDetails,
        }
    }
}

/// One file's failure: what to tell the user, and the technical detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    /// [`FailureKind::message`], kept here so the UI and log need no lookup.
    pub message: &'static str,
    /// The raw engine stderr or the io error, plus a short explanation of
    /// which step failed. Shown only on request.
    pub detail: String,
}

impl Failure {
    pub fn new(kind: FailureKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            message: kind.message(),
            detail: detail.into(),
        }
    }

    /// The offered control.
    pub fn action(&self) -> Action {
        self.kind.action()
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.message, self.detail)
    }
}

/// Which step of the pipeline an error came from. The same engine error
/// means different things in different steps: a probe failing on a file is
/// "can't read", a normalize failing usually is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Probe,
    Measure,
    Normalize,
    Verify,
}

impl Step {
    fn label(self) -> &'static str {
        match self {
            Self::Probe => "reading the file format",
            Self::Measure => "measuring loudness",
            Self::Normalize => "writing the normalized file",
            Self::Verify => "checking the encoded file",
        }
    }
}

/// `true` if `e` means the disk is full.
pub(crate) fn is_disk_full(e: &io::Error) -> bool {
    if e.kind() == io::ErrorKind::StorageFull || e.kind() == io::ErrorKind::QuotaExceeded {
        return true;
    }
    match e.raw_os_error() {
        // ENOSPC, EDQUOT.
        #[cfg(unix)]
        Some(code) => code == libc_enospc() || code == libc_edquot(),
        // ERROR_HANDLE_DISK_FULL, ERROR_DISK_FULL.
        #[cfg(windows)]
        Some(code) => code == 39 || code == 112,
        _ => false,
    }
}

#[cfg(unix)]
fn libc_enospc() -> i32 {
    28
}

#[cfg(unix)]
fn libc_edquot() -> i32 {
    // Linux 122, macOS 69.
    if cfg!(target_os = "linux") { 122 } else { 69 }
}

/// Text in engine stderr that means the disk is full: the C library's
/// `ENOSPC` message on Unix and the Win32 message on Windows.
fn stderr_says_disk_full(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("no space left on device")
        || s.contains("not enough space on the disk")
        || s.contains("disk quota exceeded")
}

/// Text in engine stderr that means the output could not be opened.
fn stderr_says_output_denied(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("permission denied") || s.contains("read-only file system")
}

/// Text in engine stderr that means the input could not be decoded.
fn stderr_says_invalid_input(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("invalid data found")
        || s.contains("could not find codec parameters")
        || s.contains("error opening input")
        || s.contains("does not contain any stream")
        || s.contains("moov atom not found")
}

/// Text in engine stderr that means the format is fine but the engine has
/// no decoder for the codec inside it (for example ADPCM in a `.wav`).
fn stderr_says_no_decoder(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("no decoder found")
        || (s.contains("decoder") && s.contains("not found"))
        || s.contains("unsupported codec")
        || s.contains("unknown codec")
}

/// Maps an io error from the pipeline's own file work (temp file, rename).
pub(crate) fn from_output_io(what: &str, path: &Path, e: &io::Error) -> Failure {
    let detail = format!("{what} {}: {e}", path.display());
    let kind = if is_disk_full(e) {
        FailureKind::DiskFull
    } else if matches!(
        e.kind(),
        io::ErrorKind::PermissionDenied
            | io::ErrorKind::ReadOnlyFilesystem
            | io::ErrorKind::NotFound
            | io::ErrorKind::NotADirectory
    ) {
        FailureKind::OutputNotWritable
    } else {
        FailureKind::Other
    };
    Failure::new(kind, detail)
}

/// What an engine error turns into.
#[derive(Debug)]
pub(crate) enum Mapped {
    Failed(Failure),
    Cancelled,
    /// The engine binary is missing, not runnable, or the wrong version:
    /// an app-level error (§4.4), not a row failure.
    EngineBroken(String),
}

/// Maps an engine error in `step`. `input` is checked again so that a file
/// deleted mid-run reads as [`FailureKind::Missing`], whatever ffmpeg printed.
pub(crate) fn from_engine(step: Step, input: &Path, e: EngineError) -> Mapped {
    let label = step.label();
    match e {
        EngineError::Cancelled => Mapped::Cancelled,
        EngineError::VersionMismatch { .. } | EngineError::Damaged { .. } => {
            Mapped::EngineBroken(e.to_string())
        }
        EngineError::Spawn(io) => {
            if is_disk_full(&io) {
                Mapped::Failed(Failure::new(
                    FailureKind::DiskFull,
                    format!("{label}: could not start the engine: {io}"),
                ))
            } else if matches!(
                io.kind(),
                // InvalidData: the file is not a program (see
                // `engine::exe::check_runnable`).
                io::ErrorKind::NotFound
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::InvalidData
            ) {
                Mapped::EngineBroken(format!("{label}: could not start the engine: {io}"))
            } else {
                Mapped::Failed(Failure::new(
                    FailureKind::Other,
                    format!("{label}: could not start the engine: {io}"),
                ))
            }
        }
        EngineError::Silent => Mapped::Failed(Failure::new(
            FailureKind::Other,
            "The file is silent, so there is no loudness to normalize.",
        )),
        EngineError::TooShort => Mapped::Failed(Failure::new(
            FailureKind::Other,
            "The file is too short to measure (under 0.4 seconds).",
        )),
        EngineError::Failed { code, stderr_tail } => {
            if let Some(kind) = input_gone(input) {
                return Mapped::Failed(Failure::new(
                    kind,
                    format!("{label}: {}\n{stderr_tail}", input.display()),
                ));
            }
            // Only the passes that write can run out of space; elsewhere a
            // "No space left on device" in stderr is just part of a file
            // name or of the file's own content.
            let writes = matches!(step, Step::Normalize | Step::Verify);
            let kind = match step {
                Step::Probe => FailureKind::Unreadable,
                _ if writes && stderr_says_disk_full(&stderr_tail) => FailureKind::DiskFull,
                _ if stderr_says_no_decoder(&stderr_tail) => FailureKind::Unreadable,
                Step::Measure if stderr_says_invalid_input(&stderr_tail) => FailureKind::Unreadable,
                _ if writes && stderr_says_output_denied(&stderr_tail) => {
                    FailureKind::OutputNotWritable
                }
                _ => FailureKind::Other,
            };
            Mapped::Failed(Failure::new(
                kind,
                format!("{label} failed (exit code {code:?}):\n{stderr_tail}"),
            ))
        }
        EngineError::Parse { what, stderr_tail } => {
            if let Some(kind) = input_gone(input) {
                return Mapped::Failed(Failure::new(kind, format!("{label}: {}", input.display())));
            }
            let kind = match step {
                Step::Probe => FailureKind::Unreadable,
                _ => FailureKind::Other,
            };
            Mapped::Failed(Failure::new(
                kind,
                format!("{label}: could not parse {what}:\n{stderr_tail}"),
            ))
        }
    }
}

/// `Some(Missing)` if `input` no longer exists, `Some(Unreadable)` if it
/// exists but cannot be opened, `None` if it is still readable.
pub(crate) fn input_gone(input: &Path) -> Option<FailureKind> {
    match std::fs::File::open(input) {
        Ok(_) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(FailureKind::Missing),
        Err(_) => Some(FailureKind::Unreadable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_and_actions_match_the_table() {
        use FailureKind::*;
        let rows = [
            (Missing, "File was moved or deleted", Action::Retry),
            (Unreadable, "Can't read this file", Action::Retry),
            (
                OutputNotWritable,
                "Can't write to output folder",
                Action::OpenSettings,
            ),
            (DiskFull, "Not enough disk space", Action::Retry),
            (Other, "Processing failed", Action::RetryWithDetails),
        ];
        for (kind, msg, action) in rows {
            let f = Failure::new(kind, "d");
            assert_eq!(f.message, msg);
            assert_eq!(f.action(), action);
            assert_eq!(f.detail, "d");
        }
    }

    #[test]
    fn disk_full_detection() {
        assert!(is_disk_full(&io::Error::from(io::ErrorKind::StorageFull)));
        #[cfg(unix)]
        assert!(is_disk_full(&io::Error::from_raw_os_error(28)));
        #[cfg(windows)]
        assert!(is_disk_full(&io::Error::from_raw_os_error(112)));
        assert!(!is_disk_full(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        assert!(stderr_says_disk_full(
            "[out#0] Error writing trailer: No space left on device"
        ));
        assert!(stderr_says_disk_full(
            "There is not enough space on the disk."
        ));
        assert!(!stderr_says_disk_full("Invalid data found"));
    }

    fn here() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_PATH"))
    }

    #[test]
    fn engine_errors_by_step() {
        let failed = |stderr: &str| EngineError::Failed {
            code: Some(1),
            stderr_tail: stderr.into(),
        };
        let kind = |m: Mapped| match m {
            Mapped::Failed(f) => Some(f.kind),
            _ => None,
        };
        assert_eq!(
            kind(from_engine(Step::Probe, here(), failed("x"))),
            Some(FailureKind::Unreadable)
        );
        assert_eq!(
            kind(from_engine(
                Step::Measure,
                here(),
                failed("Invalid data found when processing input")
            )),
            Some(FailureKind::Unreadable)
        );
        assert_eq!(
            kind(from_engine(Step::Measure, here(), failed("boom"))),
            Some(FailureKind::Other)
        );
        // A file named like a disk-full message is not a full disk.
        assert_eq!(
            kind(from_engine(
                Step::Measure,
                here(),
                failed("No space left on device.wav: Invalid data found when processing input")
            )),
            Some(FailureKind::Unreadable)
        );
        assert_eq!(
            kind(from_engine(
                Step::Measure,
                here(),
                failed(
                    "[aist#0:0/adpcm_ms] Decoding requested, but no decoder found for: adpcm_ms"
                )
            )),
            Some(FailureKind::Unreadable)
        );
        assert_eq!(
            kind(from_engine(
                Step::Normalize,
                here(),
                failed("No space left on device")
            )),
            Some(FailureKind::DiskFull)
        );
        assert_eq!(
            kind(from_engine(
                Step::Normalize,
                here(),
                failed("out.wav: Permission denied")
            )),
            Some(FailureKind::OutputNotWritable)
        );
        assert_eq!(
            kind(from_engine(
                Step::Measure,
                Path::new("/no/such/file.wav"),
                failed("whatever")
            )),
            Some(FailureKind::Missing)
        );
        assert_eq!(
            kind(from_engine(Step::Measure, here(), EngineError::Silent)),
            Some(FailureKind::Other)
        );
        assert!(matches!(
            from_engine(Step::Measure, here(), EngineError::Cancelled),
            Mapped::Cancelled
        ));
        assert!(matches!(
            from_engine(
                Step::Probe,
                here(),
                EngineError::Spawn(io::ErrorKind::NotFound.into())
            ),
            Mapped::EngineBroken(_)
        ));
        assert!(matches!(
            from_engine(
                Step::Probe,
                here(),
                EngineError::VersionMismatch {
                    expected: "9.1",
                    found: "8".into()
                }
            ),
            Mapped::EngineBroken(_)
        ));
        assert_eq!(
            kind(from_engine(
                Step::Normalize,
                here(),
                EngineError::Spawn(io::ErrorKind::StorageFull.into())
            )),
            Some(FailureKind::DiskFull)
        );
    }
}
