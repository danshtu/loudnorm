//! Background services bridge for Loudnorm Live:
//! owns the tokio runtime, bundled `FfmpegEngine`, `PcmCache`, `ImportQueue`,
//! `PlayerHandle`, `LiveSettings`, and set storage (`loudnorm-live`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use loudnorm_core::engine::{Engine, EngineError, EngineInfo, FfmpegEngine};
use loudnorm_core::instance::{self, InstanceError, InstanceLock};
use loudnorm_core::journal;
use loudnorm_live::import::{ImportConfig, ImportQueue};
use loudnorm_live::pcm_cache::{DEFAULT_MAX_BYTES, PcmCache, is_disk_full};
use loudnorm_live::player::output::{DeviceInfo, list_output_devices};
use loudnorm_live::player::{PlayerHandle, PlayerSnapshot};
use loudnorm_live::session::{Session, SessionTrack, SetState, TrackStatus, reduce};
use loudnorm_live::set::{
    LoadedSet, OpenWarning, SaveOutcome, SetError, SetSummary, add_audio_file,
    copy_linked_files_in, create_set, default_sets_root, duplicate_set, list_sets, open_from_disk,
    open_set, rename_set, resolve_track_path, save_set, track_waveform_path,
};
use loudnorm_live::settings::{LiveSettings, default_settings_path, load_settings, save_settings};
use loudnorm_live::types::{
    Command, Effect, ImportError, ImportEvent, Intent, OutputId, PlayerEvent, SetId, TrackId,
};
use loudnorm_live::waveform::Waveform;
use tokio::sync::{mpsc, oneshot};

use crate::platform;

/// Banner shown above the set (`04` §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub text: String,
    pub action: Option<BannerAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BannerAction {
    ChooseOutput,
    Resume,
    RetrySave,
    ShowSetFolder,
}

/// Launch outcome: either ready to open the main window, or another copy is running.
pub enum Launch {
    Ready(Box<LiveBackend>),
    AlreadyRunning,
}

/// Holds all non-UI state and background workers; never blocks the GPUI thread on audio/FFmpeg.
pub struct LiveBackend {
    _lock: Option<InstanceLock>,
    runtime: tokio::runtime::Runtime,
    cache: Arc<PcmCache>,
    import_queue: ImportQueue,
    import_rx: mpsc::UnboundedReceiver<ImportEvent>,
    player: PlayerHandle,
    pub sets_root: PathBuf,
    pub settings_path: PathBuf,
    pub log_path: Option<PathBuf>,
    pub settings: LiveSettings,
    pub loaded_sets: HashMap<SetId, LoadedSet>,
    pub set_summaries: Vec<SetSummary>,
    pub waveforms: HashMap<TrackId, Waveform>,
    pub session: Session,
    pub devices: Vec<DeviceInfo>,
    pub banner: Option<Banner>,
    /// Tracks sets waiting for the 500 ms debounced save (`03` §5).
    dirty_sets: HashMap<SetId, Instant>,
    /// Sets whose last save failed; retried automatically every 5 s (`03` §5).
    failed_saves: HashMap<SetId, Instant>,
    /// Asynchronous startup `Engine::self_check` result (`02` §8, D-22, D-45).
    engine_check_rx: Option<oneshot::Receiver<Result<EngineInfo, EngineError>>>,
    /// Maps pending imports to their `(SetId, TrackId)` so PCM + waveforms save to the right set.
    pending_imports: HashMap<TrackId, (SetId, PathBuf)>,
    pub last_disconnected_main: Option<(OutputId, String)>,
    /// Timestamp of the last jump so rapid double-taps of `⌥←`/`⌥→` accumulate cleanly
    /// before the audio thread updates `snapshot().main_position`.
    last_jump_at: Option<Instant>,
}

impl LiveBackend {
    /// Performs startup recovery, loads settings & sets, and starts the player and import queue.
    pub fn launch(log_path: Option<PathBuf>) -> Launch {
        let data_dir = platform::data_dir();
        let engine_paths = platform::engine_paths();

        let (lock, journal) = if let Some(ref d) = data_dir {
            let _ = std::fs::create_dir_all(d);
            match instance::acquire(d) {
                Ok(l) => {
                    let jpath = d.join(journal::FILE_NAME);
                    let (_report, j) = l.recover(&jpath, &engine_paths.ffmpeg);
                    (Some(l), Some(j))
                }
                Err(InstanceError::AlreadyRunning { .. }) => {
                    log::info!("another instance is already running");
                    return Launch::AlreadyRunning;
                }
                Err(e) => {
                    log::warn!("instance lock unavailable, continuing without crash journal: {e}");
                    (None, None)
                }
            }
        } else {
            (None, None)
        };

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("create tokio runtime");

        let cache_dir = platform::pcm_cache_dir();
        let cache = Arc::new(
            PcmCache::open(&cache_dir, DEFAULT_MAX_BYTES).expect("open PCM cache directory"),
        );
        let _ = cache.sweep_orphans();

        let mut engine = FfmpegEngine::new(&engine_paths.ffmpeg, &engine_paths.ffprobe);
        if let Some(j) = journal {
            let obs: Arc<dyn loudnorm_core::engine::SpawnObserver> = j;
            engine = engine.with_spawn_observer(obs);
        }
        let engine: Arc<dyn Engine> = Arc::new(engine);

        // Non-blocking startup engine self-check (`02` §8, D-22, D-45).
        let (engine_check_tx, engine_check_rx) = oneshot::channel();
        let engine_for_check = Arc::clone(&engine);
        runtime.spawn(async move {
            let res = engine_for_check.self_check().await;
            let _ = engine_check_tx.send(res);
        });

        let (import_queue, import_rx) =
            ImportQueue::new(engine, Arc::clone(&cache), ImportConfig::default());

        let settings_path = default_settings_path();
        let (mut settings, _warn) = load_settings(&settings_path);
        let sets_root = default_sets_root();
        let _ = std::fs::create_dir_all(&sets_root);

        let devices = list_output_devices();
        // If no main output saved yet, pick the current default device by stable ID (never system default stream).
        if settings.main_output.is_none()
            && let Some(def) = devices.iter().find(|d| d.is_default).or(devices.first())
        {
            settings.main_output = Some(def.id.clone());
        }
        settings = settings.sanitized();

        // Load existing sets or create an initial set.
        let mut set_summaries = list_sets(&sets_root).unwrap_or_default();
        if set_summaries.is_empty() {
            let _ = create_set(&sets_root, "Untitled set");
            set_summaries = list_sets(&sets_root).unwrap_or_default();
        }

        let initial_folder = settings
            .last_set_id
            .as_ref()
            .and_then(|id| set_summaries.iter().find(|s| &s.id == id))
            .or_else(|| set_summaries.first())
            .map(|s| s.folder.clone())
            .expect("at least one set exists");

        let initial_loaded = open_set(&initial_folder).unwrap_or_else(|e| {
            log::warn!(
                "failed to open initial set {}: {e}; creating fresh set",
                initial_folder.display()
            );
            create_set(&sets_root, "Untitled set").unwrap()
        });
        let initial_id = initial_loaded.doc.id.clone();

        let mut loaded_sets = HashMap::new();
        let mut waveforms = HashMap::new();
        let mut initial_banner = if !engine_paths.found {
            log::error!(
                "bundled FFmpeg engine not found at {}",
                engine_paths.ffmpeg.display()
            );
            Some(Banner {
                text:
                    "The bundled FFmpeg engine was not found. Importing new audio is unavailable."
                        .into(),
                action: None,
            })
        } else {
            None
        };
        match initial_loaded.warning {
            Some(OpenWarning::NewerVersionReadOnly { version }) => {
                log::warn!(
                    "opened set '{}' read-only (schema v{version} > current)",
                    initial_loaded.doc.name
                );
                initial_banner = Some(Banner {
                    text: "This set was made with a newer Loudnorm Live. You can play it but not change it.".into(),
                    action: None,
                });
            }
            Some(OpenWarning::RebuiltFromAudio { ref backup }) => {
                log::warn!(
                    "rebuilt corrupt set '{}' from Audio/ (backup at {})",
                    initial_loaded.doc.name,
                    backup.display()
                );
            }
            None => {}
        }

        log::info!(
            "startup ready: {} audio output device(s), main={:?}, preview={:?}, house_level={:.1} LUFS, set='{}' ({} track(s))",
            devices.len(),
            settings.main_output.as_ref().map(|id| id.0.as_str()),
            settings.preview_output.as_ref().map(|id| id.0.as_str()),
            settings.house_level_lufs,
            initial_loaded.doc.name,
            initial_loaded.doc.tracks.len()
        );

        let initial_state = build_set_state(&initial_loaded, &cache, &mut waveforms);
        loaded_sets.insert(initial_id.clone(), initial_loaded);

        let mut session = Session::new(initial_state);
        session.house_level_lufs = settings.house_level_lufs;
        session.peak_ceiling_db = settings.peak_ceiling_db;
        session.has_preview_output = settings.preview_output.is_some();

        let player = PlayerHandle::spawn_cpal(None);
        player.send(Command::SetOutputs {
            main: settings.main_output.clone(),
            preview: settings.preview_output.clone(),
        });
        player.send(Command::SetFades {
            crossfade: Duration::from_secs_f64(settings.crossfade_secs),
            fade_out: Duration::from_secs_f64(settings.fade_out_secs),
            fade_in: settings.fade_in_on_launch,
        });

        let mut backend = Self {
            _lock: lock,
            runtime,
            cache,
            import_queue,
            import_rx,
            player,
            sets_root,
            settings_path,
            log_path,
            settings,
            loaded_sets,
            set_summaries,
            waveforms,
            session,
            devices,
            banner: initial_banner,
            dirty_sets: HashMap::new(),
            failed_saves: HashMap::new(),
            engine_check_rx: Some(engine_check_rx),
            pending_imports: HashMap::new(),
            last_disconnected_main: None,
            last_jump_at: None,
        };

        // Preload 2s heads for ready tracks & kick off cache rebuilds for tracks missing from PCM cache.
        backend.prepare_tracks_in_set(&initial_id);
        Launch::Ready(Box::new(backend))
    }

    /// Dispatches one user/system [`Intent`] through the pure reducer and runs its [`Effect`]s.
    pub fn dispatch(&mut self, intent: Intent) {
        let jump_settled = self
            .last_jump_at
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(80));
        if matches!(
            intent,
            Intent::Jump(loudnorm_live::types::JumpTo::RelativeSecs(_))
        ) && jump_settled
            && let Some(p) = self.session.playing.as_mut()
        {
            p.position = self.player.snapshot().main_position;
        }
        let is_jump = matches!(intent, Intent::Jump(_));
        let clears_jump = matches!(
            intent,
            Intent::LaunchNext | Intent::PadKey(_) | Intent::Stop | Intent::FadeOut
        );

        let effects = reduce(&mut self.session, intent);
        if is_jump {
            self.last_jump_at = Some(Instant::now());
        } else if clears_jump {
            self.last_jump_at = None;
        }
        self.execute_effects(effects);
    }

    fn execute_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Player(cmd) => {
                    if let Command::Launch {
                        ref track, gain_db, ..
                    } = cmd
                    {
                        let title = self.track_title(track).unwrap_or(track.0.as_str());
                        log::info!(
                            "launch track '{}' ({}) gain={gain_db:+.1} dB",
                            title,
                            track.0
                        );
                    }
                    self.player.send(cmd);
                }
                Effect::SaveSet(set_id) => {
                    self.dirty_sets.insert(set_id, Instant::now());
                }
                Effect::Import { set, track, path } => {
                    self.start_import(set, track, path);
                }
                Effect::CancelImport { track } => {
                    self.import_queue.cancel(&track);
                    self.pending_imports.remove(&track);
                }
                Effect::CreateSet => match create_set(&self.sets_root, "Untitled set") {
                    Ok(loaded) => self.register_and_open_set(loaded),
                    Err(e) => log::error!("failed to create new set: {e}"),
                },
                Effect::DuplicateSet(src_id) => {
                    self.flush_dirty_sets();
                    if let Some(src_loaded) = self.loaded_sets.get(&src_id) {
                        let new_name = format!("{} copy", src_loaded.doc.name);
                        let src_folder = src_loaded.folder.clone();
                        match duplicate_set(&src_folder, &self.sets_root, &new_name) {
                            Ok((dup, _)) => self.register_and_open_set(dup),
                            Err(e) => {
                                log::error!("failed to duplicate set {}: {e}", src_folder.display())
                            }
                        }
                    }
                }
                Effect::CopyLinkedIn(set_id) => {
                    self.flush_dirty_sets();
                    if let Some(loaded) = self.loaded_sets.get_mut(&set_id) {
                        match copy_linked_files_in(loaded) {
                            Ok(count) => {
                                log::info!(
                                    "copied {count} linked file(s) into set '{}'",
                                    loaded.doc.name
                                );
                                if let Some(st) = self.session.sets.get_mut(&set_id) {
                                    for (dst, src) in
                                        st.tracks.iter_mut().zip(loaded.doc.tracks.iter())
                                    {
                                        dst.track.source = src.source.clone();
                                    }
                                }
                                self.refresh_set_summaries();
                            }
                            Err(e) => log::error!(
                                "failed to copy linked files into set '{}': {e}",
                                loaded.doc.name
                            ),
                        }
                    }
                }
                Effect::OpenFromDisk(ext_folder) => {
                    match open_from_disk(&ext_folder, &self.sets_root) {
                        Ok(loaded) => self.register_and_open_set(loaded),
                        Err(e) => {
                            log::error!("failed to open external set {}: {e}", ext_folder.display())
                        }
                    }
                }
            }
        }
    }

    fn track_title(&self, track_id: &TrackId) -> Option<&str> {
        self.session
            .sets
            .values()
            .find_map(|st| st.get(track_id).map(|t| t.track.name.as_str()))
    }

    fn start_import(&mut self, set_id: SetId, track_id: TrackId, source_path: PathBuf) {
        let mut import_path = source_path.clone();
        if let Some(loaded) = self.loaded_sets.get(&set_id) {
            match add_audio_file(loaded, &source_path, self.settings.copy_audio_into_set) {
                Ok((track_src, _)) => {
                    import_path = resolve_track_path(&loaded.folder, &track_src);
                    if let Some(st) = self.session.sets.get_mut(&set_id)
                        && let Some(t) = st.get_mut(&track_id)
                    {
                        t.track.source = track_src;
                    }
                    self.dirty_sets.insert(set_id.clone(), Instant::now());
                }
                Err(SetError::Io(ref io_err)) if is_disk_full(io_err) => {
                    log::error!(
                        "disk full while copying {} into set '{}'",
                        source_path.display(),
                        loaded.doc.name
                    );
                    // Disk full copying into set: fail this pad without touching playback (`03` §10).
                    self.dispatch(Intent::Import(ImportEvent::Failed {
                        track: track_id,
                        reason: ImportError::DiskFull,
                    }));
                    return;
                }
                Err(e) => {
                    log::warn!(
                        "could not copy {} into set '{}', analyzing original path instead: {e}",
                        source_path.display(),
                        loaded.doc.name
                    );
                }
            }
        }
        self.pending_imports
            .insert(track_id.clone(), (set_id, import_path.clone()));
        let _guard = self.runtime.enter();
        self.import_queue.enqueue(track_id, import_path);
    }

    fn register_and_open_set(&mut self, loaded: LoadedSet) {
        let id = loaded.doc.id.clone();
        let state = build_set_state(&loaded, &self.cache, &mut self.waveforms);
        match loaded.warning {
            Some(OpenWarning::NewerVersionReadOnly { version }) => {
                log::warn!(
                    "opened set '{}' read-only (schema v{version} > current)",
                    loaded.doc.name
                );
                self.banner = Some(Banner {
                    text: "This set was made with a newer Loudnorm Live. You can play it but not change it.".into(),
                    action: None,
                });
            }
            Some(OpenWarning::RebuiltFromAudio { ref backup }) => {
                log::warn!(
                    "rebuilt corrupt set '{}' from Audio/ (backup at {})",
                    loaded.doc.name,
                    backup.display()
                );
            }
            None => {}
        }
        log::info!(
            "opened set '{}' ({} track(s)) at {}",
            loaded.doc.name,
            loaded.doc.tracks.len(),
            loaded.folder.display()
        );
        self.loaded_sets.insert(id.clone(), loaded);
        self.session.sets.insert(id.clone(), state);
        self.dispatch(Intent::OpenSet(id.clone()));
        self.prepare_tracks_in_set(&id);
        self.settings.last_set_id = Some(id);
        let _ = save_settings(&self.settings_path, &self.settings);
        self.refresh_set_summaries();
    }

    /// Opens a set from the set switcher menu by folder path without interrupting playback (`02` §4.5).
    pub fn open_set_folder(&mut self, folder: &Path) {
        self.flush_dirty_sets();
        if let Some(existing_id) = self
            .loaded_sets
            .iter()
            .find(|(_, l)| l.folder == folder)
            .map(|(id, _)| id.clone())
        {
            self.dispatch(Intent::OpenSet(existing_id.clone()));
            self.prepare_tracks_in_set(&existing_id);
            self.settings.last_set_id = Some(existing_id);
            let _ = save_settings(&self.settings_path, &self.settings);
            return;
        }
        match open_set(folder) {
            Ok(loaded) => self.register_and_open_set(loaded),
            Err(e) => log::error!("failed to open set {}: {e}", folder.display()),
        }
    }

    /// Renames the currently open set on disk and in memory.
    pub fn rename_open_set(&mut self, new_name: &str) {
        let clean = if new_name.trim().is_empty() {
            "Untitled set"
        } else {
            new_name.trim()
        };
        self.dispatch(Intent::RenameSet(clean.to_owned()));
        let open_id = self.session.open_set.clone();
        self.sync_doc_from_session(&open_id);
        if let Some(loaded) = self.loaded_sets.get_mut(&open_id)
            && let Err(e) = rename_set(loaded, clean)
        {
            log::error!("failed to rename set to '{clean}': {e}");
        }
        self.dirty_sets.remove(&open_id);
        self.refresh_set_summaries();
    }

    fn prepare_tracks_in_set(&mut self, set_id: &SetId) {
        let mut to_rebuild = Vec::new();
        let mut to_preload = Vec::new();
        if let (Some(loaded), Some(st)) =
            (self.loaded_sets.get(set_id), self.session.sets.get(set_id))
        {
            for t in &st.tracks {
                match &t.status {
                    TrackStatus::Ready { pcm, .. } => {
                        to_preload.push((pcm.sha256, pcm.path.clone()));
                    }
                    TrackStatus::Preparing { .. } => {
                        let audio_path = resolve_track_path(&loaded.folder, &t.track.source);
                        if audio_path.is_file() {
                            to_rebuild.push((t.id().clone(), audio_path));
                        }
                    }
                    TrackStatus::Missing | TrackStatus::Failed(_) => {}
                }
            }
        }
        for (sha, path) in to_preload {
            self.player.preload_head(sha, path);
        }
        let _guard = self.runtime.enter();
        for (tid, path) in to_rebuild {
            self.pending_imports
                .insert(tid.clone(), (set_id.clone(), path.clone()));
            self.import_queue.enqueue(tid, path);
        }
    }

    /// Polls player events, import events, debounced autosaves, and output device changes.
    /// Returns `true` if UI state changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;

        // 1. Player events
        for ev in self.player.drain_events() {
            changed = true;
            match &ev {
                PlayerEvent::OutputLost { which, name } => match which {
                    loudnorm_live::types::Which::Main => {
                        if let Some(id) = self.settings.main_output.clone() {
                            self.last_disconnected_main = Some((id, name.clone()));
                        }
                        self.banner = Some(Banner {
                            text: format!("{name} was disconnected. Playback is paused."),
                            action: Some(BannerAction::ChooseOutput),
                        });
                    }
                    loudnorm_live::types::Which::Preview => {
                        self.banner = Some(Banner {
                            text: format!("{name} was disconnected. Preview is off."),
                            action: None,
                        });
                        self.settings.preview_output = None;
                        self.session.has_preview_output = false;
                        let _ = save_settings(&self.settings_path, &self.settings);
                    }
                },
                PlayerEvent::OutputReady { which } => {
                    if matches!(which, loudnorm_live::types::Which::Main) {
                        self.last_disconnected_main = None;
                    }
                }
                _ => {}
            }
            self.dispatch(Intent::Player(ev));
        }

        // 2. Import events
        while let Ok(ev) = self.import_rx.try_recv() {
            changed = true;
            if let ImportEvent::Ready {
                ref track,
                analysis,
            } = ev
            {
                let track_id = track.clone();
                if let Some((sid, _)) = self.pending_imports.remove(&track_id)
                    && let Some(hit) = self.cache.get(&analysis.sha256)
                {
                    // Save waveform copy inside set folder (`Waveforms/<id>.wave`).
                    if let Some(loaded) = self.loaded_sets.get(&sid) {
                        let _ = hit
                            .waveform
                            .save_atomic(&track_waveform_path(&loaded.folder, &track_id));
                    }
                    self.waveforms.insert(track_id.clone(), hit.waveform);
                    self.player
                        .preload_head(hit.pcm.sha256, hit.pcm.path.clone());
                    // Dispatch ready first, then fill exact PCM cache path into TrackStatus.
                    self.dispatch(Intent::Import(ev));
                    if let Some(st) = self.session.sets.get_mut(&sid)
                        && let Some(t) = st.get_mut(&track_id)
                    {
                        t.status = TrackStatus::Ready {
                            pcm: hit.pcm,
                            damaged: analysis.damaged,
                        };
                    }
                    // Re-sync follower in case this newly-ready track is the follower!
                    let desired = self.session.desired_follower();
                    if desired.as_ref() != self.session.emitted_follower() {
                        self.player.send(Command::SetFollower(desired));
                    }
                    continue;
                }
            } else if let ImportEvent::Failed { ref track, .. } = ev {
                self.pending_imports.remove(track);
            }
            self.dispatch(Intent::Import(ev));
        }

        // 3. Lower import worker count while playing (`03` §4.1) and keep session
        //    playback position synced with the live audio clock for relative jumps (`⌥←`/`⌥→`).
        let snap = self.player.snapshot();
        if self
            .last_jump_at
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(80))
            && let Some(p) = self.session.playing.as_mut()
        {
            p.position = snap.main_position;
        }
        self.import_queue
            .set_playing(snap.main_playing && !snap.main_paused);

        // 0. Check non-blocking startup Engine::self_check result (`02` §8, D-22, D-45).
        if let Some(rx) = self.engine_check_rx.as_mut() {
            match rx.try_recv() {
                Ok(Ok(info)) => {
                    eprintln!(
                        "engine ok: ffmpeg {} at {}",
                        info.ffmpeg_version,
                        info.ffmpeg.display()
                    );
                    eprintln!("engine launch check: {}", info.checks);
                    log::info!(
                        "engine ok: ffmpeg {} at {} ({})",
                        info.ffmpeg_version,
                        info.ffmpeg.display(),
                        info.checks
                    );
                    self.engine_check_rx = None;
                }
                Ok(Err(err)) => {
                    eprintln!("engine broken: {err}");
                    log::error!("engine broken: {err}");
                    self.engine_check_rx = None;
                    if self.banner.is_none() {
                        self.banner = Some(Banner {
                            text: format!(
                                "Audio engine check failed ({err}). Already-prepared songs can still play."
                            ),
                            action: None,
                        });
                        changed = true;
                    }
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.engine_check_rx = None;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }

        // 4. Debounced 500 ms set autosave + 5 s periodic retry for failed saves (`03` §5).
        let ready_to_save: Vec<SetId> = self
            .dirty_sets
            .iter()
            .filter(|(_, ts)| ts.elapsed() >= Duration::from_millis(500))
            .map(|(id, _)| id.clone())
            .collect();
        for sid in ready_to_save {
            self.dirty_sets.remove(&sid);
            self.save_set_now(&sid);
            changed = true;
        }
        let retry_saves: Vec<SetId> = self
            .failed_saves
            .iter()
            .filter(|(_, ts)| ts.elapsed() >= Duration::from_secs(5))
            .map(|(id, _)| id.clone())
            .collect();
        for sid in retry_saves {
            self.save_set_now(&sid);
            changed = true;
        }

        changed
    }

    pub fn flush_dirty_sets(&mut self) {
        let ids: Vec<SetId> = self.dirty_sets.drain().map(|(id, _)| id).collect();
        for sid in ids {
            self.save_set_now(&sid);
        }
    }

    fn sync_doc_from_session(&mut self, set_id: &SetId) {
        if let (Some(loaded), Some(st)) = (
            self.loaded_sets.get_mut(set_id),
            self.session.sets.get(set_id),
        ) {
            loaded.doc.name = st.name.clone();
            loaded.doc.next = st.next.clone();
            loaded.doc.tracks = st.tracks.iter().map(|t| t.track.clone()).collect();
        }
    }

    pub fn save_set_now(&mut self, set_id: &SetId) {
        self.sync_doc_from_session(set_id);
        if let Some(loaded) = self.loaded_sets.get_mut(set_id) {
            if loaded.read_only {
                return;
            }
            match save_set(loaded) {
                Ok(SaveOutcome::Saved) => {
                    if self.failed_saves.remove(set_id).is_some() {
                        log::info!(
                            "set '{}' save succeeded on retry ({})",
                            loaded.doc.name,
                            loaded.folder.display()
                        );
                    }
                    if self
                        .banner
                        .as_ref()
                        .is_some_and(|b| b.action == Some(BannerAction::RetrySave))
                    {
                        self.banner = None;
                    }
                    self.refresh_set_summaries();
                }
                Ok(SaveOutcome::SavedWithConflictBackup { conflict_backup }) => {
                    self.failed_saves.remove(set_id);
                    log::warn!(
                        "set '{}' changed externally; preserved conflict backup at {}",
                        loaded.doc.name,
                        conflict_backup.display()
                    );
                    self.banner = Some(Banner {
                        text: "This set was changed on another computer. Both versions were kept."
                            .into(),
                        action: Some(BannerAction::ShowSetFolder),
                    });
                    self.refresh_set_summaries();
                }
                Err(e) => {
                    log::error!(
                        "failed to save set '{}' at {}: {e}",
                        loaded.doc.name,
                        loaded.folder.display()
                    );
                    self.failed_saves.insert(set_id.clone(), Instant::now());
                    let text = match &e {
                        SetError::Io(io_err) if is_disk_full(io_err) => {
                            "Can't save this set: the disk is full.".to_owned()
                        }
                        _ => format!("Can't save this set: {e}"),
                    };
                    self.banner = Some(Banner {
                        text,
                        action: Some(BannerAction::RetrySave),
                    });
                }
            }
        }
    }

    pub fn refresh_devices(&mut self) {
        self.devices = list_output_devices();
        // Check if a previously disconnected main device came back (`04` §4 Banner).
        if let Some((ref lost_id, ref lost_name)) = self.last_disconnected_main
            && self.devices.iter().any(|d| &d.id == lost_id)
        {
            if !self
                .banner
                .as_ref()
                .is_some_and(|b| b.action == Some(BannerAction::Resume))
            {
                log::info!("previously disconnected main output returned: '{lost_name}'");
            }
            self.banner = Some(Banner {
                text: format!("{lost_name} is back."),
                action: Some(BannerAction::Resume),
            });
        }
    }

    pub fn refresh_set_summaries(&mut self) {
        self.set_summaries = list_sets(&self.sets_root).unwrap_or_default();
    }

    /// Unconditionally reopens a returned main output device and resumes paused playback (`03` §3.4).
    pub fn reconnect_and_resume_main(&mut self, id: OutputId) {
        log::info!("reconnecting main output {} and resuming", id.0);
        self.settings.main_output = Some(id.clone());
        self.settings = self.settings.clone().sanitized();
        let _ = save_settings(&self.settings_path, &self.settings);
        self.player.send(Command::SetOutputs {
            main: self.settings.main_output.clone(),
            preview: self.settings.preview_output.clone(),
        });
        if self.session.playing.as_ref().is_some_and(|p| p.paused) {
            self.dispatch(Intent::PauseResume);
        }
    }

    pub fn update_settings(&mut self, mutator: impl FnOnce(&mut LiveSettings)) {
        let old_house = self.settings.house_level_lufs;
        let old_main = self.settings.main_output.clone();
        let old_prev = self.settings.preview_output.clone();

        mutator(&mut self.settings);
        self.settings = self.settings.clone().sanitized();
        let _ = save_settings(&self.settings_path, &self.settings);

        self.session.house_level_lufs = self.settings.house_level_lufs;
        self.session.peak_ceiling_db = self.settings.peak_ceiling_db;
        self.session.has_preview_output = self.settings.preview_output.is_some();

        self.player.send(Command::SetFades {
            crossfade: Duration::from_secs_f64(self.settings.crossfade_secs),
            fade_out: Duration::from_secs_f64(self.settings.fade_out_secs),
            fade_in: self.settings.fade_in_on_launch,
        });

        let reconnecting_main = self.last_disconnected_main.is_some();
        if self.settings.main_output != old_main
            || self.settings.preview_output != old_prev
            || reconnecting_main
        {
            if self.settings.main_output != old_main || reconnecting_main {
                self.last_disconnected_main = None;
                if self
                    .banner
                    .as_ref()
                    .is_some_and(|b| b.action == Some(BannerAction::ChooseOutput))
                {
                    if self.session.playing.as_ref().is_some_and(|p| p.paused) {
                        self.banner = Some(Banner {
                            text: "Output ready. Playback is paused.".into(),
                            action: Some(BannerAction::Resume),
                        });
                    } else {
                        self.banner = None;
                    }
                }
            }
            log::info!(
                "updating audio outputs: main={:?}, preview={:?}",
                self.settings.main_output.as_ref().map(|id| id.0.as_str()),
                self.settings
                    .preview_output
                    .as_ref()
                    .map(|id| id.0.as_str())
            );
            self.player.send(Command::SetOutputs {
                main: self.settings.main_output.clone(),
                preview: self.settings.preview_output.clone(),
            });
            if self.settings.preview_output.is_none() && self.session.preview.is_some() {
                self.session.preview = None;
                self.player.send(Command::PreviewStop);
            }
        }

        // Smoothly ramp playing track gain over 0.5 s if house level changed (`03` §3.3).
        if (self.settings.house_level_lufs - old_house).abs() > 1e-6 {
            log::info!(
                "house level changed: {old_house:.1} -> {:.1} LUFS",
                self.settings.house_level_lufs
            );
            if let Some(ref p) = self.session.playing
                && let Some(st) = self.session.sets.get(&p.set_id)
                && let Some(t) = st.get(&p.track_id)
                && let Some(loudness) = t.track.loudness
            {
                let gain_db = self.session.track_gain_db(loudness);
                self.player.send(Command::SetGain { gain_db });
            }
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> PlayerSnapshot {
        self.player.snapshot()
    }

    #[must_use]
    pub fn open_set_folder_path(&self) -> Option<PathBuf> {
        self.loaded_sets
            .get(&self.session.open_set)
            .map(|l| l.folder.clone())
    }

    /// Returns the active log file path, falling back to the logs folder if known.
    #[must_use]
    pub fn log_reveal_path(&self) -> Option<PathBuf> {
        self.log_path
            .clone()
            .or_else(|| platform::data_dir().map(|d| loudnorm_core::log::dir_in(&d)))
    }

    pub fn shutdown(&mut self) {
        let snap = self.player.snapshot();
        log::info!(
            "shutting down (main_underruns={}, preview_underruns={})",
            snap.main_underruns,
            snap.preview_underruns
        );
        self.import_queue.cancel_all();
        self.player.send(Command::Stop);
        self.player.send(Command::PreviewStop);
        self.flush_dirty_sets();
        let _ = save_settings(&self.settings_path, &self.settings);
    }
}

fn build_set_state(
    loaded: &LoadedSet,
    cache: &PcmCache,
    waveforms: &mut HashMap<TrackId, Waveform>,
) -> SetState {
    let mut state = SetState::new(loaded.doc.id.clone(), loaded.doc.name.clone());
    state.next = loaded.doc.next.clone();
    state.read_only = loaded.read_only;

    for track in &loaded.doc.tracks {
        let audio_path = resolve_track_path(&loaded.folder, &track.source);
        let status = if !audio_path.is_file() {
            TrackStatus::Missing
        } else if let (Some(sha), Some(_loud)) = (track.sha256, track.loudness) {
            if let Some(hit) = cache.get(&sha) {
                waveforms.insert(track.id.clone(), hit.waveform);
                TrackStatus::Ready {
                    pcm: hit.pcm,
                    damaged: hit.analysis.damaged,
                }
            } else {
                // Load saved waveform from set if available while PCM cache rebuilds.
                if let Ok(wf) = Waveform::load(&track_waveform_path(&loaded.folder, &track.id)) {
                    waveforms.insert(track.id.clone(), wf);
                }
                TrackStatus::Preparing { fraction: None }
            }
        } else {
            TrackStatus::Preparing { fraction: None }
        };
        state.tracks.push(SessionTrack {
            track: track.clone(),
            status,
        });
    }
    state
}
