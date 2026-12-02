//! Settings autosave (§4.1: no Save button).
//!
//! Saves run on one dedicated thread, in order, so a slow disk never blocks
//! the UI and an older save can never land after a newer one. Requests that
//! queue up while a save runs are coalesced into the newest. The UI
//! debounces changes before it sends them (see `views::settings_screen`).

use std::sync::mpsc;
use std::time::Duration;

use loudnorm_core::settings::{LoadOutcome, Settings, SettingsStore};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The outcome of one save, for the quiet inline notice.
pub type SaveResult = Result<(), String>;

enum Request {
    Save(Settings),
    /// Answers once every earlier save is done.
    Flush(mpsc::Sender<()>),
}

/// The handle the UI keeps.
pub struct Autosave {
    /// `None`: read-only session, nothing is ever written.
    tx: Option<mpsc::Sender<Request>>,
}

/// What launch makes of the settings read (P6 review): the settings to use,
/// a notice for the user if any, and the saver. When the read did not
/// finish in time the real file may still hold the user's settings, so
/// the session runs on the defaults **without ever saving**: an autosave
/// would overwrite them.
pub fn after_load(
    loaded: Result<LoadOutcome, mpsc::RecvTimeoutError>,
    store: SettingsStore,
) -> (
    LoadOutcome,
    Option<String>,
    Autosave,
    UnboundedReceiver<SaveResult>,
) {
    match loaded {
        Ok(loaded) => {
            let (saver, results) = Autosave::start(store);
            (loaded, None, saver, results)
        }
        Err(e) => {
            log::warn!("settings: not read ({e:?}); using defaults, nothing will be saved");
            let (_tx, results) = unbounded_channel();
            (
                LoadOutcome {
                    settings: Settings::default(),
                    warnings: Vec::new(),
                },
                Some(
                    "Your settings could not be read in time, so the defaults are used. \
                     Changes are not saved until Loudnorm is restarted."
                        .to_owned(),
                ),
                Autosave { tx: None },
                results,
            )
        }
    }
}

impl Autosave {
    /// Starts the saver thread for `store`. Results arrive on the receiver.
    pub fn start(store: SettingsStore) -> (Self, UnboundedReceiver<SaveResult>) {
        let (tx, rx) = mpsc::channel();
        let (results, results_rx) = unbounded_channel();
        let spawned = std::thread::Builder::new()
            .name("settings-autosave".into())
            .spawn(move || run(&store, &rx, &results));
        if let Err(e) = spawned {
            log::error!("settings autosave thread not started: {e}");
        }
        (Self { tx: Some(tx) }, results_rx)
    }

    /// `false` in a read-only session ([`after_load`]).
    pub fn saves(&self) -> bool {
        self.tx.is_some()
    }

    /// Saves `settings` (already sanitized, D-16) soon. Nothing in a
    /// read-only session.
    pub fn save(&self, settings: Settings) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Request::Save(settings));
        }
    }

    /// Waits up to `timeout` for every save sent so far (at exit). Blocks
    /// the calling thread; the UI uses [`Autosave::flush_later`].
    pub fn flush(&self, timeout: Duration) -> bool {
        self.flush_later()
            .is_some_and(|done| done.recv_timeout(timeout).is_ok())
    }

    /// Asks for a flush without waiting: the receiver gets `()` once every
    /// save sent so far is done (`None` if the saver thread is gone).
    pub fn flush_later(&self) -> Option<mpsc::Receiver<()>> {
        let (ack, done) = mpsc::channel();
        match &self.tx {
            Some(tx) => tx.send(Request::Flush(ack)).ok().map(|()| done),
            // Nothing to wait for.
            None => ack.send(()).ok().map(|()| done),
        }
    }
}

fn run(store: &SettingsStore, rx: &mpsc::Receiver<Request>, results: &UnboundedSender<SaveResult>) {
    while let Ok(first) = rx.recv() {
        let mut latest = None;
        let mut acks = Vec::new();
        let mut take = |req| match req {
            Request::Save(s) => latest = Some(s),
            Request::Flush(ack) => acks.push(ack),
        };
        take(first);
        // Coalesce whatever queued up meanwhile.
        while let Ok(more) = rx.try_recv() {
            take(more);
        }
        if let Some(settings) = latest {
            let result = store.save(&settings).map_err(|e| e.to_string());
            match &result {
                Ok(()) => log::info!("settings saved"),
                Err(e) => log::warn!("settings not saved: {e}"),
            }
            let _ = results.send(result);
        }
        for ack in acks {
            let _ = ack.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loudnorm_core::settings::Target;

    fn temp_store(name: &str) -> (std::path::PathBuf, SettingsStore) {
        let dir =
            std::env::temp_dir().join(format!("loudnorm-autosave-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = SettingsStore::at(dir.join("settings.json"));
        (dir, store)
    }

    #[test]
    fn saves_in_order_and_the_newest_wins() {
        let (dir, store) = temp_store("order");
        let (saver, mut results) = Autosave::start(store.clone());
        for lufs in [-20.0, -19.0, -18.0] {
            saver.save(Settings {
                target: Target::Custom(lufs),
                ..Settings::default()
            });
        }
        assert!(saver.flush(Duration::from_secs(10)));
        assert_eq!(store.load().settings.target, Target::Custom(-18.0));
        assert!(results.try_recv().is_ok_and(|r| r.is_ok()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// P6 review: a settings read that timed out must not lead to the
    /// defaults being autosaved over the user's real settings.
    #[test]
    fn a_timed_out_load_never_saves_over_the_file() {
        let (dir, store) = temp_store("timeout");
        let mine = Settings {
            target: Target::Custom(-19.0),
            ..Settings::default()
        };
        store.save(&mine).unwrap();
        let path = dir.join("settings.json");
        let before = std::fs::read(&path).unwrap();

        let (loaded, notice, saver, _) =
            after_load(Err(mpsc::RecvTimeoutError::Timeout), store.clone());
        assert_eq!(
            loaded.settings,
            Settings::default(),
            "defaults for the session"
        );
        assert!(notice.unwrap().contains("not saved"));
        assert!(!saver.saves());
        // The session edits and quits: nothing is written.
        saver.save(Settings {
            target: Target::Custom(-30.0),
            ..Settings::default()
        });
        assert!(saver.flush(Duration::from_secs(1)));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(store.load().settings, mine);

        // A load in time saves as usual.
        let (_, notice, saver, _) = after_load(Ok(store.load()), store.clone());
        assert!(notice.is_none() && saver.saves());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reports_save_errors() {
        let (dir, _) = temp_store("error");
        // A config dir that is a file: the save must fail, not panic.
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();
        let (saver, mut results) =
            Autosave::start(SettingsStore::at(blocker.join("settings.json")));
        saver.save(Settings::default());
        assert!(saver.flush(Duration::from_secs(10)));
        assert!(results.try_recv().is_ok_and(|r| r.is_err()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
