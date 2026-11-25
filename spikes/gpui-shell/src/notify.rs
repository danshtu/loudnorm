//! Batch-complete OS notification.
//!
//! Default path: GPUI's built-in `cx.show_system_notification`.
//! - Linux: `org.freedesktop.Notifications` over D-Bus (GPUI uses notify-rust
//!   internally), app name from `set_app_identity`.
//! - macOS: `UNUserNotificationCenter`. It only works from an `.app` bundle,
//!   and asks the user for permission the first time.
//! - Windows: WinRT toast. GPUI registers the AppUserModelID passed to
//!   `set_app_identity` itself, so no Start-menu shortcut is needed.
//!
//! Fallback: `notify-rust`, used where GPUI cannot deliver (macOS outside an
//! app bundle), or when forced with `SPIKE_NOTIFY=notify-rust`
//! (`SPIKE_NOTIFY=gpui` forces GPUI). Every send logs `NOTIFY via=…`. GPUI
//! reports delivery problems only through `log`, which `main.rs` prints as
//! `LOG …` lines.

use gpui_kit::{App, SystemNotification};

pub const IDENTIFIER: &str = "io.github.danshtu.loudnorm.spike";
pub const APP_NAME: &str = "Loudnorm GPUI Spike";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Path {
    Gpui,
    NotifyRust,
}

fn choose() -> (Path, &'static str) {
    match std::env::var("SPIKE_NOTIFY").as_deref() {
        Ok("notify-rust") => return (Path::NotifyRust, "forced by SPIKE_NOTIFY"),
        Ok("gpui") => return (Path::Gpui, "forced by SPIKE_NOTIFY"),
        _ => {}
    }
    if cfg!(target_os = "macos") && !running_from_app_bundle() {
        return (
            Path::NotifyRust,
            "not running from an .app bundle (UNUserNotificationCenter needs one)",
        );
    }
    (Path::Gpui, "default")
}

pub fn batch_finished(body: String, cx: &App) {
    let (path, reason) = choose();
    match path {
        Path::Gpui => {
            cx.show_system_notification(SystemNotification {
                tag: "batch-finished".into(),
                title: "Batch finished".into(),
                body: body.clone().into(),
                actions: Vec::new(),
            });
            println!("NOTIFY via=gpui reason={reason:?} body={body:?}");
        }
        Path::NotifyRust => notify_rust_fallback(body, reason),
    }
}

/// Runs on a background thread: `show()` blocks on D-Bus/WinRT.
fn notify_rust_fallback(body: String, reason: &'static str) {
    let spawned = std::thread::Builder::new()
        .name("notify".into())
        .spawn(move || {
            let mut n = notify_rust::Notification::new();
            n.summary("Batch finished").body(&body).appname(APP_NAME);
            #[cfg(target_os = "windows")]
            {
                n.app_id(IDENTIFIER);
            }
            match n.show() {
                Ok(_) => println!("NOTIFY via=notify-rust reason={reason:?} sent body={body:?}"),
                Err(e) => println!("NOTIFY via=notify-rust reason={reason:?} failed error={e}"),
            }
        });
    if let Err(e) = spawned {
        println!("NOTIFY via=notify-rust failed to spawn thread: {e}");
    }
}

fn running_from_app_bundle() -> bool {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false)
}
