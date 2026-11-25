//! Dynamic-dependency checks: the engine may only link OS system libraries.

use std::path::Path;
use std::process::Command;

/// Returns the dynamic libraries `exe` needs, after checking each one is a
/// system library for `triple`.
pub fn check_system_only(exe: &Path, triple: &str) -> Result<Vec<String>, String> {
    let libs = if triple.contains("windows") {
        pe_imports(&std::fs::read(exe).map_err(|e| format!("{}: {e}", exe.display()))?)?
    } else if triple.contains("apple") {
        otool_libs(exe)?
    } else {
        ldd_libs(exe)?
    };
    let bad: Vec<&String> = libs.iter().filter(|l| !is_system_lib(l, triple)).collect();
    if bad.is_empty() {
        Ok(libs)
    } else {
        Err(format!(
            "{} links non-system libraries: {bad:?}",
            exe.display()
        ))
    }
}

fn is_system_lib(lib: &str, triple: &str) -> bool {
    if triple.contains("windows") {
        let l = lib.to_ascii_lowercase();
        const SYSTEM_DLLS: [&str; 15] = [
            "kernel32.dll",
            "msvcrt.dll",
            "ucrtbase.dll",
            "advapi32.dll",
            "bcrypt.dll",
            "shell32.dll",
            "user32.dll",
            "ole32.dll",
            "psapi.dll",
            "ws2_32.dll",
            "secur32.dll",
            "shlwapi.dll",
            "gdi32.dll",
            "ntdll.dll",
            "winmm.dll",
        ];
        l.starts_with("api-ms-win-") || SYSTEM_DLLS.contains(&l.as_str())
    } else if triple.contains("apple") {
        lib.starts_with("/usr/lib/") || lib.starts_with("/System/Library/")
    } else {
        const SYSTEM_SOS: [&str; 7] = [
            "linux-vdso.so.1",
            "ld-linux-x86-64.so.2",
            "libc.so.6",
            "libm.so.6",
            "libpthread.so.0",
            "libdl.so.2",
            "librt.so.1",
        ];
        let base = lib.rsplit('/').next().unwrap_or(lib);
        SYSTEM_SOS.contains(&base)
    }
}

fn run(cmd: &mut Command) -> Result<(bool, String), String> {
    let out = cmd.output().map_err(|e| format!("running {cmd:?}: {e}"))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

/// `ldd`: an empty list for a static executable.
fn ldd_libs(exe: &Path) -> Result<Vec<String>, String> {
    let (ok, text) = run(Command::new("ldd").arg(exe))?;
    if text.contains("not a dynamic executable") || text.contains("statically linked") {
        return Ok(Vec::new());
    }
    if !ok {
        return Err(format!("ldd {} failed: {text}", exe.display()));
    }
    Ok(text
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .map(str::to_owned)
        .collect())
}

/// `otool -L`: every load command path.
fn otool_libs(exe: &Path) -> Result<Vec<String>, String> {
    let (ok, text) = run(Command::new("otool").arg("-L").arg(exe))?;
    if !ok {
        return Err(format!("otool -L {} failed: {text}", exe.display()));
    }
    Ok(text
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .map(str::to_owned)
        .collect())
}

/// DLL names from a PE32+ image's import and delay-import directories.
/// Parsed directly so the check runs without `objdump`/`dumpbin`.
pub fn pe_imports(img: &[u8]) -> Result<Vec<String>, String> {
    let u16_at = |o: usize| -> Result<u16, String> {
        img.get(o..o + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| "PE: truncated".to_owned())
    };
    let u32_at = |o: usize| -> Result<u32, String> {
        img.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| "PE: truncated".to_owned())
    };
    if img.get(0..2) != Some(b"MZ") {
        return Err("PE: no MZ header".into());
    }
    let pe = u32_at(0x3c)? as usize;
    if img.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err("PE: no PE signature".into());
    }
    let coff = pe + 4;
    let n_sections = u16_at(coff + 2)? as usize;
    let opt = coff + 20;
    let opt_size = u16_at(coff + 16)? as usize;
    let data_dirs = match u16_at(opt)? {
        0x20b => opt + 112,
        0x10b => opt + 96,
        m => return Err(format!("PE: unknown optional header magic {m:#x}")),
    };
    let sections = opt + opt_size;
    let rva_to_off = |rva: u32| -> Result<usize, String> {
        for i in 0..n_sections {
            let s = sections + i * 40;
            let vsize = u32_at(s + 8)?;
            let vaddr = u32_at(s + 12)?;
            let raw_size = u32_at(s + 16)?;
            let raw_ptr = u32_at(s + 20)?;
            if rva >= vaddr && rva < vaddr + vsize.max(raw_size) {
                return Ok((rva - vaddr + raw_ptr) as usize);
            }
        }
        Err(format!("PE: RVA {rva:#x} not in any section"))
    };
    let c_str = |off: usize| -> Result<String, String> {
        let rest = img.get(off..).ok_or("PE: truncated")?;
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or("PE: unterminated name")?;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    };

    let mut dlls = Vec::new();
    // (data directory index, descriptor size, offset of the name RVA)
    for (dir, desc_size, name_field) in [(1usize, 20usize, 12usize), (13, 32, 4)] {
        let rva = u32_at(data_dirs + dir * 8)?;
        if rva == 0 {
            continue;
        }
        let mut d = rva_to_off(rva)?;
        loop {
            let name_rva = u32_at(d + name_field)?;
            if name_rva == 0 {
                break;
            }
            dlls.push(c_str(rva_to_off(name_rva)?)?);
            d += desc_size;
        }
    }
    Ok(dlls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_lib_allowlists() {
        let w = "x86_64-pc-windows-msvc";
        assert!(is_system_lib("KERNEL32.dll", w));
        assert!(is_system_lib("api-ms-win-crt-runtime-l1-1-0.dll", w));
        assert!(!is_system_lib("libwinpthread-1.dll", w));
        let m = "aarch64-apple-darwin";
        assert!(is_system_lib("/usr/lib/libSystem.B.dylib", m));
        assert!(!is_system_lib("/opt/homebrew/lib/libmp3lame.0.dylib", m));
        let l = "x86_64-unknown-linux-gnu";
        assert!(is_system_lib("/lib64/ld-linux-x86-64.so.2", l));
        assert!(!is_system_lib("libmp3lame.so.0", l));
    }

    #[test]
    fn pe_parser_rejects_garbage() {
        assert!(pe_imports(b"not a PE file").is_err());
        assert!(pe_imports(b"").is_err());
    }
}
