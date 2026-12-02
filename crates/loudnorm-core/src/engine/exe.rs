//! What an engine executable is, before anything runs it (P6 launch check).
//!
//! - [`detect`] reads the format magic: ELF, Mach-O (thin or universal), PE,
//!   or a `#!` script.
//! - [`sha256_file`] hashes it, for the comparison with the pinned build
//!   ([`super::PINNED_HASHES`]).
//!
//! The spawner refuses anything that is not a native executable before it
//! starts it ([`check_runnable`]); on Unix it then execs with `execve`,
//! which never hands a file to `/bin/sh` (see `process.rs`).

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// An executable file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExeFormat {
    /// Linux and other Unix systems.
    Elf,
    /// macOS, thin or universal ("fat").
    MachO,
    /// Windows (`MZ` header with a `PE\0\0` signature).
    Pe,
    /// A `#!` script. Recognised only to be refused: the engine is always
    /// a native binary.
    Script,
}

impl ExeFormat {
    /// The format this OS runs natively.
    pub const fn native() -> Self {
        if cfg!(target_os = "macos") {
            Self::MachO
        } else if cfg!(windows) {
            Self::Pe
        } else {
            Self::Elf
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Elf => "ELF",
            Self::MachO => "Mach-O",
            Self::Pe => "PE",
            Self::Script => "#! script",
        }
    }

    /// The name with its article: "an ELF", "a Mach-O".
    pub const fn with_article(self) -> &'static str {
        match self {
            Self::Elf => "an ELF",
            Self::MachO => "a Mach-O",
            Self::Pe => "a PE",
            Self::Script => "a #! script",
        }
    }
}

/// How many bytes [`read_head`] reads: enough for a PE header's signature.
const HEAD: usize = 4096;

/// The format of an executable whose file starts with `head`, or `None` for
/// anything else (text, audio, zeros, a truncated file).
pub fn detect(head: &[u8]) -> Option<ExeFormat> {
    let magic = |m: &[u8]| head.starts_with(m);
    if magic(b"\x7fELF") {
        return Some(ExeFormat::Elf);
    }
    const MACHO: [[u8; 4]; 7] = [
        [0xfe, 0xed, 0xfa, 0xce], // 32-bit, big-endian
        [0xce, 0xfa, 0xed, 0xfe], // 32-bit, little-endian
        [0xfe, 0xed, 0xfa, 0xcf], // 64-bit, big-endian
        [0xcf, 0xfa, 0xed, 0xfe], // 64-bit, little-endian
        [0xca, 0xfe, 0xba, 0xbe], // universal
        [0xbe, 0xba, 0xfe, 0xca], // universal, swapped
        [0xca, 0xfe, 0xba, 0xbf], // universal, 64-bit offsets
    ];
    if MACHO.iter().any(|m| magic(m)) {
        return Some(ExeFormat::MachO);
    }
    if magic(b"MZ") {
        // e_lfanew at 0x3c points at the "PE\0\0" signature.
        let at = head.get(0x3c..0x40)?;
        let offset = u32::from_le_bytes(at.try_into().ok()?) as usize;
        return (head.get(offset..offset.checked_add(4)?)? == b"PE\0\0").then_some(ExeFormat::Pe);
    }
    if magic(b"#!") {
        return Some(ExeFormat::Script);
    }
    None
}

/// `InvalidData` unless `path` is a regular file. Checked before opening:
/// opening a FIFO waits for a writer, forever.
fn regular_file(path: &Path) -> io::Result<()> {
    if std::fs::metadata(path)?.is_file() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a regular file", path.display()),
        ))
    }
}

/// The first bytes of `path` (up to 4 KB). `InvalidData` if it is not a
/// regular file (a FIFO, a device, a folder).
pub fn read_head(path: &Path) -> io::Result<Vec<u8>> {
    regular_file(path)?;
    let mut head = Vec::with_capacity(HEAD);
    File::open(path)?.take(HEAD as u64).read_to_end(&mut head)?;
    Ok(head)
}

/// Lower-case hex SHA-256 of the file at `path`.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    regular_file(path)?;
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The file `program` names: itself if it has a directory part, otherwise
/// the first match in `PATH` (as `execvp` would find it). `None` if nothing
/// is found; then the spawn itself reports "not found".
pub fn resolve_program(program: &Path) -> Option<PathBuf> {
    if program.components().count() > 1 || program.is_absolute() {
        return Some(program.to_owned());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Refuses to start anything but an executable of this OS's own format:
/// no `#!` script, no text, no foreign binary. `InvalidData` names the
/// problem. A missing file passes, so the spawn reports it as usual; an
/// unreadable one passes too (exec may still be allowed), and the spawn
/// decides.
pub fn check_runnable(program: &Path) -> io::Result<()> {
    let Some(path) = resolve_program(program) else {
        return Ok(());
    };
    let head = match read_head(&path) {
        Ok(head) => head,
        // Not a regular file (a FIFO would make even the check hang).
        Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(e),
        Err(_) => return Ok(()),
    };
    let native = ExeFormat::native();
    match detect(&head) {
        Some(f) if f == native => Ok(()),
        Some(other) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} is {} file, not {} executable",
                path.display(),
                other.with_article(),
                native.with_article()
            ),
        )),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} is not a program (no {} header; {} bytes)",
                path.display(),
                native.name(),
                std::fs::metadata(&path).map_or(0, |m| m.len())
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_each_format() {
        assert_eq!(detect(b"\x7fELF\x02\x01\x01"), Some(ExeFormat::Elf));
        assert_eq!(detect(&[0xcf, 0xfa, 0xed, 0xfe, 7]), Some(ExeFormat::MachO));
        assert_eq!(detect(&[0xca, 0xfe, 0xba, 0xbe, 0]), Some(ExeFormat::MachO));
        assert_eq!(detect(b"#!/bin/sh\necho hi\n"), Some(ExeFormat::Script));
        let mut pe = vec![0u8; 0x100];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        assert_eq!(detect(&pe), Some(ExeFormat::Pe));
        // MZ without the PE signature (an old DOS stub, or garbage).
        pe[0x80] = b'X';
        assert_eq!(detect(&pe), None);
        // e_lfanew pointing past the head.
        let mut far = vec![0u8; 0x40];
        far[..2].copy_from_slice(b"MZ");
        far[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(detect(&far), None);
    }

    #[test]
    fn garbage_is_no_executable() {
        assert_eq!(detect(b""), None);
        assert_eq!(detect(b"echo pwned > stray-file\n"), None);
        assert_eq!(detect(b"RIFF\x24\x08\0\0WAVEfmt "), None);
        assert_eq!(detect(&[0u8; 64]), None);
        assert_eq!(detect(b"\x7fEL"), None, "truncated");
    }

    /// A FIFO in the engine's place is refused at once, never opened.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("ffmpeg");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = tx.send((check_runnable(&path), read_head(&path), sha256_file(&path)));
        });
        let (check, head, hash) = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("blocked on the FIFO");
        for e in [check.unwrap_err(), head.unwrap_err(), hash.unwrap_err()] {
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");
        }
    }

    #[test]
    fn hashes_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_files_the_shell_fallback_would_run() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let garbage = dir.path().join("ffmpeg");
        std::fs::write(&garbage, b"touch stray-file\n").unwrap();
        std::fs::set_permissions(&garbage, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = check_runnable(&garbage).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert!(e.to_string().contains("is not a program"), "{e}");
        // A #! script is refused too: the engine is a native binary.
        std::fs::write(&garbage, b"#!/bin/sh\ntrue\n").unwrap();
        let e = check_runnable(&garbage).unwrap_err();
        assert!(e.to_string().contains("is a #! script file"), "{e}");
        // Programs found in PATH are checked too.
        check_runnable(Path::new("sh")).unwrap();
        // Missing files are left to the spawn to report.
        check_runnable(&dir.path().join("nothing")).unwrap();
    }
}
