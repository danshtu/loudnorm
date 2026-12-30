//! Storage-sharing file copy (`02` §4.5, `03` §4.3 & §5):
//! uses APFS `clonefile(2)` on macOS when source and destination share a volume,
//! falling back transparently to `std::fs::copy` across volumes or other filesystems.

use std::fs;
use std::io;
use std::path::Path;

/// Outcome of [`copy_or_clone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyKind {
    /// Storage-sharing copy-on-write clone (APFS `clonefile`).
    Cloned,
    /// Full byte-for-byte copy (`std::fs::copy`).
    Copied,
}

/// Copies `src` to `dst`, preferring a copy-on-write clone on macOS APFS.
/// `dst` must not already exist (if it does, it is removed before cloning/copying).
pub fn copy_or_clone(src: &Path, dst: &Path) -> io::Result<CopyKind> {
    if dst.exists() {
        fs::remove_file(dst)?;
    }

    #[cfg(target_os = "macos")]
    {
        if try_macos_clonefile(src, dst)? {
            return Ok(CopyKind::Cloned);
        }
    }

    fs::copy(src, dst)?;
    Ok(CopyKind::Copied)
}

#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "macOS clonefile(2) is the only way to create APFS copy-on-write clones"
)]
fn try_macos_clonefile(src: &Path, dst: &Path) -> io::Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let src_c = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in src path"))?;
    let dst_c = CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in dst path"))?;

    // SAFETY: `clonefile` is a standard macOS libc syscall taking two NUL-terminated
    // C path strings and a u32 flags bitmask (0 = default). Both `CString`s live for
    // the duration of the call.
    let rc = unsafe { libc::clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
    if rc == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    // EXDEV (cross-volume) or ENOTSUP/ENOTTY/EINVAL (non-APFS filesystem) -> fall back to fs::copy.
    if matches!(
        err.raw_os_error(),
        Some(libc::EXDEV | libc::ENOTSUP | libc::EINVAL | libc::EOPNOTSUPP)
    ) {
        return Ok(false);
    }
    Err(err)
}
