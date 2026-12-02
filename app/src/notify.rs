//! The "batch complete" notification (handoff §3 step 6, P6), through
//! GPUI's built-in API (D-12). Whether to send one is decided by
//! [`crate::view_model::batch_notification`]; this module only talks to the
//! OS.
//!
//! - **Linux:** the XDG notification service over D-Bus (GPUI uses
//!   `notify-rust`), named after the app identity set at launch.
//! - **Windows:** a toast under the AppUserModelID
//!   [`crate::platform::IDENTIFIER`], the same one the installer gives the
//!   Start-menu shortcut (D-11; `cargo-packager`'s NSIS template sets it to
//!   the package `identifier`, checked by a test).
//! - **macOS:** `UNUserNotificationCenter`. GPUI asks for permission only
//!   when the first notification is posted, and posts it before the answer
//!   arrives, so the first one was refused ("Notifications are not allowed
//!   for this application", spike). [`prepare`] asks earlier, when the user
//!   starts the first batch with the setting on, so the answer is in by the
//!   time the batch ends. A refusal is quiet: GPUI logs it and posts
//!   nothing.

use gpui_kit::{App, SharedString, SystemNotification};

/// Notifications replace each other: only the latest batch result shows.
const TAG: &str = "batch-complete";

/// Called when a batch starts while "Notify when batch completes" is on.
/// On macOS, asks for permission once per run (off the UI thread); a no-op
/// elsewhere.
pub fn prepare() {
    #[cfg(target_os = "macos")]
    macos::request_authorization_once();
}

/// Posts the notification.
pub fn send(cx: &App, title: &str, body: &str) {
    log::info!("notification: {title}: {body}");
    cx.show_system_notification(SystemNotification {
        tag: SharedString::from(TAG),
        title: SharedString::from(title.to_owned()),
        body: SharedString::from(body.to_owned()),
        actions: Vec::new(),
    });
}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::Once;

    use block2::RcBlock;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError};
    use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};

    static ASKED: Once = Once::new();

    pub fn request_authorization_once() {
        ASKED.call_once(|| {
            // The notification center can wait on a system service: never on
            // the UI thread.
            let spawned = std::thread::Builder::new()
                .name("notification-permission".into())
                .spawn(request_authorization);
            if let Err(e) = spawned {
                log::warn!("notification permission not requested: {e}");
            }
        });
    }

    fn request_authorization() {
        autoreleasepool(|_| {
            // UserNotifications aborts the process outside an app bundle
            // (a bare `cargo run`); GPUI skips notifications there too.
            if NSBundle::mainBundle().bundleIdentifier().is_none() {
                log::info!("notifications: not running from an app bundle");
                return;
            }
            let center = UNUserNotificationCenter::currentNotificationCenter();
            let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
                if !error.is_null() {
                    log::info!("notification permission: the request failed");
                } else {
                    log::info!(
                        "notification permission: {}",
                        if granted.as_bool() {
                            "granted"
                        } else {
                            "refused (no notifications will be shown)"
                        }
                    );
                }
            });
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &done,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    /// D-11: the toast's AppUserModelID is the installer shortcut's. The
    /// NSIS template of cargo-packager sets the shortcut's ID to the
    /// package `identifier` (`ApplicationID::Set ... "${IDENTIFIER}"`).
    #[test]
    fn the_notification_identity_matches_every_package() {
        let packaging = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging");
        for file in ["windows.toml", "macos.toml", "linux.toml"] {
            let text = std::fs::read_to_string(packaging.join(file)).unwrap();
            let id = text
                .lines()
                .find_map(|l| l.trim().strip_prefix("identifier"))
                .and_then(|v| v.split('"').nth(1));
            assert_eq!(id, Some(crate::platform::IDENTIFIER), "{file}");
        }
    }
}
