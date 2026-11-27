//! Reduced-motion mode for machines without a GPU.
//!
//! With a software renderer (llvmpipe/lavapipe on Linux, WARP on Windows)
//! every redraw is rasterized on the CPU: the Measuring spinner alone cost
//! 19 % of a core on Xvfb and 64 % under nested weston. In reduced-motion
//! mode the spinner is replaced by step text with an elapsed-seconds counter
//! (so a long file still visibly progresses), and the queue redraws at most
//! every `REDUCED_TICK`, only when something visible changed, instead of
//! every `TICK`.
//!
//! `SPIKE_REDUCED_MOTION=1` forces it on, `SPIKE_REDUCED_MOTION=0` forces it off.

use std::time::Duration;

/// Queue timer with a GPU: smooth progress.
pub const TICK: Duration = Duration::from_millis(50);
/// Queue timer with a software renderer: at most 2 redraws a second, and
/// only when the visible text changed (see `ShellView::on_tick`).
pub const REDUCED_TICK: Duration = Duration::from_millis(500);

/// Device names of software rasterizers. GPUI flags llvmpipe/lavapipe as
/// software, but reports Windows WARP ("Microsoft Basic Render Driver",
/// vendor 0x1414) as a normal adapter.
const SOFTWARE_DEVICES: &[&str] = &[
    "llvmpipe",
    "lavapipe",
    "softpipe",
    "swiftshader",
    "basic render driver",
];

/// Returns (reduced_motion, reason).
pub fn decide(renderer: Option<(&str, &str, bool)>) -> (bool, String) {
    match std::env::var("SPIKE_REDUCED_MOTION").as_deref() {
        Ok("1") => return (true, "forced by SPIKE_REDUCED_MOTION=1".into()),
        Ok("0") => return (false, "forced by SPIKE_REDUCED_MOTION=0".into()),
        _ => {}
    }
    match renderer {
        Some((device, driver, emulated)) if is_software(device, driver, emulated) => {
            (true, format!("software renderer: {device}"))
        }
        Some((device, _, _)) => (false, format!("hardware renderer: {device}")),
        // macOS reports no GPU details; Metal there is always hardware.
        None => (false, "renderer not reported".into()),
    }
}

pub fn is_software(device: &str, driver: &str, emulated: bool) -> bool {
    let device = device.to_lowercase();
    emulated
        || SOFTWARE_DEVICES.iter().any(|s| device.contains(s))
        || driver.contains("0x1414") && device.contains("microsoft")
}

/// "12 s" under a minute, "1:05" after.
pub fn elapsed(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s} s")
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_software_renderers() {
        assert!(is_software(
            "llvmpipe (LLVM 20.1.2, 256 bits)",
            "llvmpipe",
            true
        ));
        assert!(is_software("llvmpipe (LLVM 23.1.4)", "llvmpipe", false));
        assert!(is_software(
            "Microsoft Basic Render Driver",
            "Unknown Vendor (ID: 0x1414)",
            false
        ));
        assert!(!is_software(
            "AMD Radeon Graphics (RADV REMBRANDT)",
            "radv",
            false
        ));
        assert!(!is_software("NVIDIA GeForce RTX 4070", "NVIDIA", false));
        assert!(!is_software("Intel(R) UHD Graphics 620", "Intel", false));
    }

    #[test]
    fn formats_elapsed() {
        assert_eq!(elapsed(Duration::from_millis(900)), "0 s");
        assert_eq!(elapsed(Duration::from_secs(12)), "12 s");
        assert_eq!(elapsed(Duration::from_secs(65)), "1:05");
    }
}
