//! Batch-complete OS notification through `notify-rust`.
//!
//! - Linux: D-Bus `org.freedesktop.Notifications` (zbus, no libdbus).
//! - macOS: `mac-notification-sys`. It needs a bundle id, so the app uses its
//!   own id when it runs from a `.app` bundle.
//! - Windows: WinRT toast. A toast needs an AppUserModelID that a Start-menu
//!   shortcut has registered. The NSIS installer registers the bundle
//!   identifier, so the app uses it when installed and PowerShell's id otherwise.

pub const IDENTIFIER: &str = "io.github.danshtu.loudnorm.spike";
pub const APP_NAME: &str = "Loudnorm GPUI Spike";

/// Sends the notification on a background thread, because `show()` blocks
/// on D-Bus/WinRT and must not stall the UI thread. Logs the outcome on stdout.
pub fn batch_finished(body: String) {
    let spawned = std::thread::Builder::new()
        .name("notify".into())
        .spawn(move || match show(&body) {
            Ok(()) => println!("NOTIFY sent body={body:?}"),
            Err(e) => println!("NOTIFY failed error={e}"),
        });
    if let Err(e) = spawned {
        println!("NOTIFY failed to spawn thread: {e}");
    }
}

fn show(body: &str) -> Result<(), String> {
    let mut n = notify_rust::Notification::new();
    n.summary("Batch finished").body(body).appname(APP_NAME);

    #[cfg(target_os = "macos")]
    {
        if running_from_bundle() {
            // Errors if already set; that is fine.
            let _ = notify_rust::set_application(IDENTIFIER);
        }
    }

    #[cfg(target_os = "windows")]
    {
        if installed_by_nsis() {
            n.app_id(IDENTIFIER);
        }
    }

    n.show().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn running_from_bundle() -> bool {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn installed_by_nsis() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("uninstall.exe").is_file()))
        .unwrap_or(false)
}
