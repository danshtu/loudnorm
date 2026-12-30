//! Playback engine (`03` §3): voices, mixer, 2 ms look-ahead limiter,
//! post-limiter output meter, resampling, and dual outputs (main + preview).

pub mod limiter;
pub mod meter;
pub mod mixer;
pub mod output;
pub mod resample;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::pcm_cache::{PCM_CHANNELS, PCM_SAMPLE_RATE};
use crate::player::meter::{MeterAtomics, MeterReading};
use crate::player::mixer::{Mixer, MixerAtomics, MixerCmd, MixerEvent, Voice, VoiceTag};
use crate::player::output::{ActiveStream, CpalOutput, Output, StreamInfo};
use crate::player::resample::StreamResampler;
use crate::types::{Command, OutputId, PcmRef, PlayerEvent, Sha256, TrackId, Which};

/// First 2 seconds of each ready pad kept in memory for instant start (`03` §3.2).
pub const PRELOAD_HEAD_FRAMES: usize = (PCM_SAMPLE_RATE as usize) * 2;
pub const PRELOAD_HEAD_SAMPLES: usize = PRELOAD_HEAD_FRAMES * (PCM_CHANNELS as usize);

const DEFAULT_CROSSFADE: Duration = Duration::from_secs(2);
const DEFAULT_FADE_OUT: Duration = Duration::from_secs(3);
const LAUNCH_RAMP_MS: f64 = 5.0;
const JUMP_FADE_MS: f64 = 10.0;
const PAUSE_FADE_MS: f64 = 10.0;
const STOP_FADE_MS: f64 = 10.0;
const CUT_FADE_MS: f64 = 30.0;
const GAIN_RAMP_SECS: f64 = 0.5;
const UNDERRUN_LOG_COOLDOWN: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
struct UnderrunLogState {
    last_logged_at: Option<Instant>,
    suppressed: u64,
}

impl UnderrunLogState {
    fn log(&mut self, which: Which, total_underruns: u64) {
        let now = Instant::now();
        let should_log = self
            .last_logged_at
            .is_none_or(|t| now.duration_since(t) >= UNDERRUN_LOG_COOLDOWN);
        if should_log {
            let suppressed = self.suppressed;
            self.suppressed = 0;
            self.last_logged_at = Some(now);
            if suppressed > 0 {
                tracing::warn!(
                    which = ?which,
                    total_underruns,
                    suppressed_since_last = suppressed,
                    "audio underrun"
                );
            } else {
                tracing::warn!(which = ?which, total_underruns, "audio underrun");
            }
        } else {
            self.suppressed += 1;
        }
    }
}

/// Atomic UI snapshot read each frame without locking or waiting on audio (`03` §3.5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerSnapshot {
    pub main_position: Duration,
    pub main_playing: bool,
    pub main_paused: bool,
    pub preview_position: Duration,
    pub preview_playing: bool,
    pub meter: MeterReading,
    pub main_underruns: u64,
    pub preview_underruns: u64,
}

struct StreamSlot {
    _stream: Box<dyn ActiveStream>,
    info: StreamInfo,
    cmd_tx: Producer<MixerCmd>,
    retire_rx: Consumer<Voice>,
    event_rx: Consumer<MixerEvent>,
    error_flag: Arc<Mutex<Option<String>>>,
    reader_threads: Vec<JoinHandle<()>>,
}

impl StreamSlot {
    fn poll_cleanup(&mut self) {
        while let Ok(_old) = self.retire_rx.pop() {
            // Dropped off the audio thread.
        }
        self.reader_threads.retain(|h| !h.is_finished());
    }
}

/// Core player state machine; owns the [`Output`] backend and manages main & preview streams.
///
/// Can be driven synchronously in deterministic tests (with [`crate::fake::RecordingOutput`])
/// or hosted on a dedicated thread via [`PlayerHandle`].
pub struct PlayerCore<O: Output> {
    output: O,
    main_id: Option<OutputId>,
    preview_id: Option<OutputId>,
    main_slot: Option<StreamSlot>,
    preview_slot: Option<StreamSlot>,
    main_atomics: Arc<MixerAtomics>,
    preview_atomics: Arc<MixerAtomics>,
    meter_atomics: Arc<MeterAtomics>,
    main_sample_rate: Arc<AtomicU64>,
    preview_sample_rate: Arc<AtomicU64>,
    crossfade: Duration,
    fade_out: Duration,
    fade_in: bool,
    next_tag: VoiceTag,
    tag_to_track: HashMap<VoiceTag, TrackId>,
    /// Current foreground main track (used by `Command::Jump` and disconnect recovery).
    current_main: Option<(TrackId, PcmRef, f32)>,
    /// Saved paused position when the main output disconnects or switches (`03` §3.4 rule 3).
    /// Playback stays silent until an explicit `Command::Resume`, which rebuilds the voice here.
    paused_recovery_pos: Option<Duration>,
    /// Atomic mirror of `paused_recovery_pos` (in ms, or `u64::MAX` when none) so
    /// [`PlayerHandle::snapshot`] keeps the playhead frozen at the paused position.
    paused_recovery_ms: Arc<AtomicU64>,
    /// Staged follower metadata so `Continued` updates `current_main` cleanly.
    staged_follower: Option<(TrackId, PcmRef, f32)>,
    /// First 2 s of ready pads kept in memory (`03` §3.2).
    preloaded_heads: HashMap<Sha256, Arc<Vec<f32>>>,
    /// When `true`, voices are loaded synchronously into their ring buffer instead of
    /// spawning a background reader thread (used for deterministic offline tests).
    sync_reader: bool,
    main_underrun_log: UnderrunLogState,
    preview_underrun_log: UnderrunLogState,
    events: Vec<PlayerEvent>,
}

impl<O: Output> PlayerCore<O> {
    #[must_use]
    pub fn new(output: O) -> Self {
        Self {
            output,
            main_id: None,
            preview_id: None,
            main_slot: None,
            preview_slot: None,
            main_atomics: Arc::new(MixerAtomics::new()),
            preview_atomics: Arc::new(MixerAtomics::new()),
            meter_atomics: Arc::new(MeterAtomics::new()),
            main_sample_rate: Arc::new(AtomicU64::new(u64::from(PCM_SAMPLE_RATE))),
            preview_sample_rate: Arc::new(AtomicU64::new(u64::from(PCM_SAMPLE_RATE))),
            crossfade: DEFAULT_CROSSFADE,
            fade_out: DEFAULT_FADE_OUT,
            fade_in: false,
            next_tag: 1,
            tag_to_track: HashMap::new(),
            current_main: None,
            paused_recovery_pos: None,
            paused_recovery_ms: Arc::new(AtomicU64::new(u64::MAX)),
            staged_follower: None,
            preloaded_heads: HashMap::new(),
            sync_reader: false,
            main_underrun_log: UnderrunLogState::default(),
            preview_underrun_log: UnderrunLogState::default(),
            events: Vec::new(),
        }
    }

    /// Enables synchronous ring-buffer prefill for deterministic offline tests.
    #[must_use]
    pub fn with_sync_reader(mut self, sync_reader: bool) -> Self {
        self.sync_reader = sync_reader;
        self
    }

    /// Preloads the first 2 seconds of a decoded PCM file into memory (`03` §3.2).
    pub fn preload_head(&mut self, sha: Sha256, pcm_path: &Path) -> std::io::Result<()> {
        if self.preloaded_heads.contains_key(&sha) {
            return Ok(());
        }
        let mut f = File::open(pcm_path)?;
        let max_bytes = PRELOAD_HEAD_SAMPLES * 4;
        let mut raw = vec![0u8; max_bytes];
        let mut filled = 0;
        while filled < max_bytes {
            let n = f.read(&mut raw[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        let mut samples = Vec::with_capacity(filled / 4);
        for chunk in raw[..filled].as_chunks::<4>().0 {
            samples.push(f32::from_le_bytes(*chunk));
        }
        self.preloaded_heads.insert(sha, Arc::new(samples));
        Ok(())
    }

    /// Retains only heads in `keep` (e.g. open set + playing + follower + preview).
    pub fn retain_heads(&mut self, keep: &HashSet<Sha256>) {
        self.preloaded_heads.retain(|k, _| keep.contains(k));
    }

    fn set_paused_recovery(&mut self, pos: Option<Duration>) {
        self.paused_recovery_pos = pos;
        let ms = pos.map_or(u64::MAX, |d| d.as_millis() as u64);
        self.paused_recovery_ms.store(ms, Ordering::Relaxed);
    }

    /// Reads the current lock-free UI snapshot.
    #[must_use]
    pub fn snapshot(&self) -> PlayerSnapshot {
        let main_sr = self.main_sample_rate.load(Ordering::Relaxed).max(1);
        let prev_sr = self.preview_sample_rate.load(Ordering::Relaxed).max(1);
        let main_frames = self.main_atomics.position_frames.load(Ordering::Relaxed);
        let prev_frames = self.preview_atomics.position_frames.load(Ordering::Relaxed);
        let recovery_ms = self.paused_recovery_ms.load(Ordering::Relaxed);
        let (main_position, main_playing, main_paused) = if recovery_ms != u64::MAX {
            (Duration::from_millis(recovery_ms), true, true)
        } else {
            (
                Duration::from_secs_f64((main_frames as f64) / (main_sr as f64)),
                self.main_atomics.playing.load(Ordering::Relaxed),
                self.main_atomics.paused.load(Ordering::Relaxed),
            )
        };
        PlayerSnapshot {
            main_position,
            main_playing,
            main_paused,
            preview_position: Duration::from_secs_f64((prev_frames as f64) / (prev_sr as f64)),
            preview_playing: self.preview_atomics.playing.load(Ordering::Relaxed),
            meter: self.meter_atomics.load(),
            main_underruns: self.main_atomics.underrun_count.load(Ordering::Relaxed),
            preview_underruns: self.preview_atomics.underrun_count.load(Ordering::Relaxed),
        }
    }

    /// Applies one [`Command`] from the session.
    pub fn handle_command(&mut self, cmd: Command) {
        self.poll();
        match cmd {
            Command::SetOutputs { main, preview } => {
                // Rule (03 §3.4): main and preview must be two different devices.
                let preview = match (&main, preview) {
                    (Some(m), Some(p)) if m == &p => None,
                    (_, p) => p,
                };
                if main != self.main_id || (main.is_some() && self.main_slot.is_none()) {
                    // If switching away from an active stream while a track is loaded, preserve
                    // its position and stay paused until the user explicitly resumes (`03` §3.4).
                    if self.main_slot.is_some()
                        && self.current_main.is_some()
                        && self.paused_recovery_pos.is_none()
                    {
                        let pos = self.snapshot().main_position;
                        self.set_paused_recovery(Some(pos));
                        self.main_atomics.paused.store(true, Ordering::Relaxed);
                    }
                    self.open_output(Which::Main, main);
                }
                if preview != self.preview_id || (preview.is_some() && self.preview_slot.is_none())
                {
                    self.open_output(Which::Preview, preview);
                }
            }
            Command::SetFades {
                crossfade,
                fade_out,
                fade_in,
            } => {
                self.crossfade = crossfade;
                self.fade_out = fade_out;
                self.fade_in = fade_in;
            }
            Command::Launch {
                track,
                source,
                gain_db,
            } => {
                let Some(sr) = self.main_slot.as_ref().map(|s| s.info.sample_rate) else {
                    tracing::warn!(track = %track.0, "launch ignored: no main output open");
                    return;
                };
                tracing::info!(
                    track = %track.0,
                    gain_db = format_args!("{gain_db:+.1}"),
                    crossfade_ms = self.crossfade.as_millis() as u64,
                    fade_in = self.fade_in,
                    sample_rate = sr,
                    "player launch"
                );
                let tag = self.alloc_tag(track.clone());
                let voice =
                    self.build_voice(Which::Main, tag, &source, gain_db, Duration::ZERO, sr);
                let crossfade_frames = secs_to_frames(self.crossfade.as_secs_f64(), sr);
                let launch_ramp_frames = ms_to_frames(LAUNCH_RAMP_MS, sr);
                let cut_frames = ms_to_frames(CUT_FADE_MS, sr);
                if let Some(slot) = self.main_slot.as_mut() {
                    let _ = slot.cmd_tx.push(MixerCmd::Launch {
                        voice,
                        crossfade_frames,
                        fade_in_new: self.fade_in,
                        launch_ramp_frames,
                        cut_frames,
                    });
                }
                self.current_main = Some((track, source, gain_db));
                self.set_paused_recovery(None);
                self.staged_follower = None;
            }
            Command::Jump { to } => {
                let Some((track, source, gain_db)) = self.current_main.clone() else {
                    return;
                };
                tracing::info!(track = %track.0, to_ms = to.as_millis() as u64, "player jump");
                if self.paused_recovery_pos.is_some() {
                    self.set_paused_recovery(Some(to));
                    return;
                }
                let Some(sr) = self.main_slot.as_ref().map(|s| s.info.sample_rate) else {
                    return;
                };
                let tag = self.alloc_tag(track);
                let voice = self.build_voice(Which::Main, tag, &source, gain_db, to, sr);
                let fade_frames = ms_to_frames(JUMP_FADE_MS, sr);
                if let Some(slot) = self.main_slot.as_mut() {
                    let _ = slot.cmd_tx.push(MixerCmd::Jump { voice, fade_frames });
                }
            }
            Command::Pause => {
                tracing::info!("player pause");
                if let Some(slot) = self.main_slot.as_mut() {
                    let fade_frames = ms_to_frames(PAUSE_FADE_MS, slot.info.sample_rate);
                    let _ = slot.cmd_tx.push(MixerCmd::Pause { fade_frames });
                }
            }
            Command::Resume => {
                if let Some(pos) = self.paused_recovery_pos {
                    if let Some((track, source, gain_db)) = self.current_main.clone()
                        && let Some(sr) = self.main_slot.as_ref().map(|s| s.info.sample_rate)
                    {
                        tracing::info!(
                            track = %track.0,
                            resume_at_ms = pos.as_millis() as u64,
                            sample_rate = sr,
                            "player resume after output recovery"
                        );
                        self.set_paused_recovery(None);
                        let tag = self.alloc_tag(track);
                        let voice = self.build_voice(Which::Main, tag, &source, gain_db, pos, sr);
                        let launch_ramp_frames = ms_to_frames(PAUSE_FADE_MS, sr);
                        let cut_frames = ms_to_frames(CUT_FADE_MS, sr);
                        if let Some(slot) = self.main_slot.as_mut() {
                            let _ = slot.cmd_tx.push(MixerCmd::Launch {
                                voice,
                                crossfade_frames: 0,
                                fade_in_new: false,
                                launch_ramp_frames,
                                cut_frames,
                            });
                        }
                        // Re-stage follower on the reopened stream if Continue was armed.
                        if let Some((ft, fs, fg)) = self.staged_follower.clone() {
                            let ftag = self.alloc_tag(ft);
                            let fvoice =
                                self.build_voice(Which::Main, ftag, &fs, fg, Duration::ZERO, sr);
                            if let Some(slot) = self.main_slot.as_mut() {
                                let _ = slot.cmd_tx.push(MixerCmd::SetFollower(Some(fvoice)));
                            }
                        }
                    }
                } else if let Some(slot) = self.main_slot.as_mut() {
                    tracing::info!("player resume");
                    let fade_frames = ms_to_frames(PAUSE_FADE_MS, slot.info.sample_rate);
                    let _ = slot.cmd_tx.push(MixerCmd::Resume { fade_frames });
                }
            }
            Command::FadeOut => {
                tracing::info!(
                    fade_out_ms = self.fade_out.as_millis() as u64,
                    "player fade out"
                );
                self.set_paused_recovery(None);
                self.staged_follower = None;
                if let Some(slot) = self.main_slot.as_mut() {
                    let fade_frames =
                        secs_to_frames(self.fade_out.as_secs_f64(), slot.info.sample_rate);
                    let _ = slot.cmd_tx.push(MixerCmd::FadeOut { fade_frames });
                }
            }
            Command::Stop => {
                tracing::info!("player stop");
                self.set_paused_recovery(None);
                self.current_main = None;
                self.staged_follower = None;
                if let Some(slot) = self.main_slot.as_mut() {
                    let fade_frames = ms_to_frames(STOP_FADE_MS, slot.info.sample_rate);
                    let _ = slot.cmd_tx.push(MixerCmd::Stop { fade_frames });
                }
            }
            Command::SetGain { gain_db } => {
                tracing::info!(
                    gain_db = format_args!("{gain_db:+.1}"),
                    "player live gain ramp"
                );
                if let Some(cur) = self.current_main.as_mut() {
                    cur.2 = gain_db;
                }
                if let Some(slot) = self.main_slot.as_mut() {
                    let ramp_frames = secs_to_frames(GAIN_RAMP_SECS, slot.info.sample_rate);
                    let _ = slot.cmd_tx.push(MixerCmd::SetGain {
                        gain_linear: db_to_linear(gain_db),
                        ramp_frames,
                    });
                }
            }
            Command::SetFollower(follower) => match follower {
                Some(f) => {
                    tracing::info!(
                        track = %f.track.0,
                        gain_db = format_args!("{:+.1}", f.gain_db),
                        "player stage continue follower"
                    );
                    self.staged_follower = Some((f.track.clone(), f.source.clone(), f.gain_db));
                    if let Some(sr) = self.main_slot.as_ref().map(|s| s.info.sample_rate) {
                        let tag = self.alloc_tag(f.track);
                        let voice = self.build_voice(
                            Which::Main,
                            tag,
                            &f.source,
                            f.gain_db,
                            Duration::ZERO,
                            sr,
                        );
                        if let Some(slot) = self.main_slot.as_mut() {
                            let _ = slot.cmd_tx.push(MixerCmd::SetFollower(Some(voice)));
                        }
                    }
                }
                None => {
                    tracing::debug!("player clear continue follower");
                    self.staged_follower = None;
                    if let Some(slot) = self.main_slot.as_mut() {
                        let _ = slot.cmd_tx.push(MixerCmd::SetFollower(None));
                    }
                }
            },
            Command::PreviewStart {
                track,
                source,
                gain_db,
                from,
            } => {
                // Rule (03 §3.4): no preview output chosen => no preview at all.
                let Some(sr) = self.preview_slot.as_ref().map(|s| s.info.sample_rate) else {
                    return;
                };
                tracing::info!(
                    track = %track.0,
                    from_ms = from.as_millis() as u64,
                    "player preview start"
                );
                let tag = self.alloc_tag(track);
                let voice = self.build_voice(Which::Preview, tag, &source, gain_db, from, sr);
                let fade = ms_to_frames(JUMP_FADE_MS, sr);
                let cut = ms_to_frames(CUT_FADE_MS, sr);
                if let Some(slot) = self.preview_slot.as_mut() {
                    let _ = slot.cmd_tx.push(MixerCmd::Launch {
                        voice,
                        crossfade_frames: fade,
                        fade_in_new: false,
                        launch_ramp_frames: ms_to_frames(LAUNCH_RAMP_MS, sr),
                        cut_frames: cut,
                    });
                }
            }
            Command::PreviewStop => {
                tracing::debug!("player preview stop");
                if let Some(slot) = self.preview_slot.as_mut() {
                    let fade_frames = ms_to_frames(STOP_FADE_MS, slot.info.sample_rate);
                    let _ = slot.cmd_tx.push(MixerCmd::Stop { fade_frames });
                }
            }
        }
    }

    /// Reclaims retired voices, polls callback events, and checks device disconnect errors.
    pub fn poll(&mut self) {
        // Main slot events & errors.
        let mut main_events = Vec::new();
        let mut main_lost: Option<(String, String)> = None;
        if let Some(slot) = self.main_slot.as_mut() {
            slot.poll_cleanup();
            while let Ok(ev) = slot.event_rx.pop() {
                main_events.push(ev);
            }
            if let Ok(mut g) = slot.error_flag.lock()
                && let Some(err_msg) = g.take()
            {
                let fade_frames = ms_to_frames(PAUSE_FADE_MS, slot.info.sample_rate);
                let _ = slot.cmd_tx.push(MixerCmd::Pause { fade_frames });
                main_lost = Some((slot.info.device_name.clone(), err_msg));
            }
        }
        for ev in main_events {
            match ev {
                MixerEvent::Started { tag } => {
                    if let Some(track) = self.tag_to_track.get(&tag).cloned() {
                        self.events.push(PlayerEvent::Started { track });
                    }
                }
                MixerEvent::Continued { from, to } => {
                    if let (Some(from_t), Some(to_t)) = (
                        self.tag_to_track.get(&from).cloned(),
                        self.tag_to_track.get(&to).cloned(),
                    ) {
                        tracing::info!(
                            from = %from_t.0,
                            to = %to_t.0,
                            "track continued seamlessly"
                        );
                        if let Some(st) = self.staged_follower.take() {
                            self.current_main = Some(st);
                        }
                        self.events.push(PlayerEvent::Continued {
                            from: from_t,
                            to: to_t,
                        });
                    }
                }
                MixerEvent::Ended { tag, reason } => {
                    if let Some(track) = self.tag_to_track.get(&tag).cloned() {
                        tracing::info!(track = %track.0, reason = ?reason, "track ended");
                        self.events.push(PlayerEvent::Ended { track, why: reason });
                    }
                }
                MixerEvent::Underrun => {
                    let total = self.main_atomics.underrun_count.load(Ordering::Relaxed);
                    self.main_underrun_log.log(Which::Main, total);
                    self.events
                        .push(PlayerEvent::Underrun { which: Which::Main });
                }
            }
        }
        if let Some((name, err_msg)) = main_lost {
            // Preserve playback position, drop dead stream, and clear `main_id` so reopening
            // the same device when plugged back in succeeds (`03` §3.4 rule 3).
            if self.current_main.is_some() {
                let pos = self.snapshot().main_position;
                self.set_paused_recovery(Some(pos));
            }
            tracing::warn!(
                which = ?Which::Main,
                device = %name,
                error = %err_msg,
                paused_at_ms = ?self.paused_recovery_pos.map(|d| d.as_millis() as u64),
                "audio output disconnected"
            );
            self.main_atomics.paused.store(true, Ordering::Relaxed);
            self.main_slot = None;
            self.main_id = None;
            self.events.push(PlayerEvent::OutputLost {
                which: Which::Main,
                name,
            });
        }

        // Preview slot events & errors.
        let mut prev_events = Vec::new();
        let mut prev_lost: Option<(String, String)> = None;
        if let Some(slot) = self.preview_slot.as_mut() {
            slot.poll_cleanup();
            while let Ok(ev) = slot.event_rx.pop() {
                prev_events.push(ev);
            }
            if let Ok(mut g) = slot.error_flag.lock()
                && let Some(err_msg) = g.take()
            {
                let fade_frames = ms_to_frames(STOP_FADE_MS, slot.info.sample_rate);
                let _ = slot.cmd_tx.push(MixerCmd::Stop { fade_frames });
                prev_lost = Some((slot.info.device_name.clone(), err_msg));
            }
        }
        for ev in prev_events {
            match ev {
                MixerEvent::Ended { tag, .. } => {
                    if let Some(track) = self.tag_to_track.get(&tag).cloned() {
                        self.events.push(PlayerEvent::PreviewEnded { track });
                    }
                }
                MixerEvent::Underrun => {
                    let total = self.preview_atomics.underrun_count.load(Ordering::Relaxed);
                    self.preview_underrun_log.log(Which::Preview, total);
                    self.events.push(PlayerEvent::Underrun {
                        which: Which::Preview,
                    });
                }
                MixerEvent::Started { .. } | MixerEvent::Continued { .. } => {}
            }
        }
        if let Some((name, err_msg)) = prev_lost {
            tracing::warn!(
                which = ?Which::Preview,
                device = %name,
                error = %err_msg,
                "audio output disconnected"
            );
            self.preview_atomics.playing.store(false, Ordering::Relaxed);
            self.preview_slot = None;
            self.preview_id = None;
            self.events.push(PlayerEvent::OutputLost {
                which: Which::Preview,
                name,
            });
        }
    }

    /// Drains all accumulated [`PlayerEvent`]s.
    pub fn drain_events(&mut self) -> Vec<PlayerEvent> {
        self.poll();
        std::mem::take(&mut self.events)
    }

    fn alloc_tag(&mut self, track: TrackId) -> VoiceTag {
        let tag = self.next_tag;
        self.next_tag += 1;
        self.tag_to_track.insert(tag, track);
        tag
    }

    fn open_output(&mut self, which: Which, id: Option<OutputId>) {
        // Close existing stream first.
        let was_open = match which {
            Which::Main => {
                let had = self.main_slot.take().is_some();
                self.main_id = id.clone();
                self.main_atomics.playing.store(false, Ordering::Relaxed);
                self.main_atomics.paused.store(false, Ordering::Relaxed);
                had
            }
            Which::Preview => {
                let had = self.preview_slot.take().is_some();
                self.preview_id = id.clone();
                self.preview_atomics.playing.store(false, Ordering::Relaxed);
                self.preview_atomics.paused.store(false, Ordering::Relaxed);
                had
            }
        };
        let Some(id) = id else {
            if was_open {
                tracing::info!(which = ?which, "audio output closed");
            }
            return;
        };

        let (cmd_tx, cmd_rx) = RingBuffer::<MixerCmd>::new(64);
        let (retire_tx, retire_rx) = RingBuffer::<Voice>::new(64);
        let (event_tx, event_rx) = RingBuffer::<MixerEvent>::new(256);
        let error_flag: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let error_flag_cb = error_flag.clone();

        let atomics = match which {
            Which::Main => self.main_atomics.clone(),
            Which::Preview => self.preview_atomics.clone(),
        };
        let meter_atomics = match which {
            Which::Main => Some(self.meter_atomics.clone()),
            Which::Preview => None,
        };
        let enable_limiter = matches!(which, Which::Main);

        let probe_sr = self
            .output
            .device_sample_rate(&id)
            .unwrap_or(PCM_SAMPLE_RATE);
        let mut mixer = Mixer::new(
            probe_sr,
            cmd_rx,
            retire_tx,
            event_tx,
            atomics,
            enable_limiter,
            meter_atomics,
        );

        let open_res = self.output.open(
            &id,
            Box::new(move |data, channels| {
                mixer.render(data, channels);
            }),
            Box::new(move |msg| {
                if let Ok(mut g) = error_flag_cb.lock() {
                    *g = Some(msg);
                }
            }),
        );

        match open_res {
            Ok((info, stream)) => {
                tracing::info!(
                    which = ?which,
                    device = %info.device_name,
                    id = %id.0,
                    sample_rate = info.sample_rate,
                    channels = info.channels,
                    "audio output opened"
                );
                match which {
                    Which::Main => {
                        self.main_sample_rate
                            .store(u64::from(info.sample_rate), Ordering::Relaxed);
                        self.main_slot = Some(StreamSlot {
                            _stream: stream,
                            info,
                            cmd_tx,
                            retire_rx,
                            event_rx,
                            error_flag,
                            reader_threads: Vec::new(),
                        });
                    }
                    Which::Preview => {
                        self.preview_sample_rate
                            .store(u64::from(info.sample_rate), Ordering::Relaxed);
                        self.preview_slot = Some(StreamSlot {
                            _stream: stream,
                            info,
                            cmd_tx,
                            retire_rx,
                            event_rx,
                            error_flag,
                            reader_threads: Vec::new(),
                        });
                    }
                }
                self.events.push(PlayerEvent::OutputReady { which });
            }
            Err(err) => {
                tracing::error!(
                    which = ?which,
                    id = %id.0,
                    error = %err,
                    "failed to open audio output"
                );
                match which {
                    Which::Main => self.main_id = None,
                    Which::Preview => self.preview_id = None,
                }
                self.events
                    .push(PlayerEvent::OutputLost { which, name: id.0 });
            }
        }
    }

    fn build_voice(
        &mut self,
        which: Which,
        tag: VoiceTag,
        source: &PcmRef,
        gain_db: f32,
        from: Duration,
        device_sr: u32,
    ) -> Voice {
        let start_src_frames =
            ((from.as_secs_f64() * f64::from(PCM_SAMPLE_RATE)).round() as u64).min(source.frames);
        let start_dst_frames = (from.as_secs_f64() * f64::from(device_sr)).round() as u64;
        let eof = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let gain_linear = db_to_linear(gain_db);

        if self.sync_reader {
            // Synchronous full load + resample into ring buffer (deterministic offline tests).
            let mut all_out = Vec::new();
            let mut resampler = StreamResampler::new(PCM_SAMPLE_RATE, device_sr);
            if let Ok(mut f) = File::open(&source.path) {
                let byte_offset = start_src_frames * u64::from(PCM_CHANNELS) * 4;
                if f.seek(SeekFrom::Start(byte_offset)).is_ok() {
                    let mut reader = BufReader::with_capacity(128 * 1024, f);
                    let mut raw = vec![0u8; 64 * 1024];
                    let mut f32s = Vec::with_capacity(16 * 1024);
                    while let Ok(n) = reader.read(&mut raw) {
                        if n == 0 {
                            break;
                        }
                        f32s.clear();
                        for c in raw[..n].as_chunks::<4>().0 {
                            f32s.push(f32::from_le_bytes(*c));
                        }
                        resampler.process(&f32s, &mut all_out);
                    }
                }
            }
            resampler.finish(&mut all_out);
            let cap = all_out.len().max(16);
            let (mut prod, cons) = RingBuffer::<f32>::new(cap);
            for s in all_out {
                let _ = prod.push(s);
            }
            eof.store(true, Ordering::Release);
            return Voice {
                tag,
                consumer: cons,
                eof,
                cancel,
                track_gain: gain_linear,
                track_gain_target: gain_linear,
                track_gain_step: 0.0,
                env: 1.0,
                env_target: 1.0,
                env_step: 0.0,
                retire_on_env_zero: false,
                retire_reason: crate::types::EndReason::Finished,
                position_frames: start_dst_frames,
                is_primary: false,
            };
        }

        // Real-time mode: 2-second ring buffer at device sample rate + reader thread.
        let ring_cap = (device_sr as usize) * 2 * 2;
        let (mut prod, cons) = RingBuffer::<f32>::new(ring_cap);
        let mut resampler = StreamResampler::new(PCM_SAMPLE_RATE, device_sr);

        // Pre-fill up to 250 ms synchronously from preloaded 2 s head when starting near 0.
        let mut resume_src_samples = (start_src_frames as usize) * (PCM_CHANNELS as usize);
        let head = self.preloaded_heads.get(&source.sha256).cloned();
        if let Some(ref h) = head
            && resume_src_samples < h.len()
        {
            let prefill_end =
                (resume_src_samples + (PCM_SAMPLE_RATE as usize / 4) * 2).min(h.len());
            let mut pre_out = Vec::with_capacity(prefill_end - resume_src_samples + 128);
            resampler.process(&h[resume_src_samples..prefill_end], &mut pre_out);
            for &s in &pre_out {
                let _ = prod.push(s);
            }
            resume_src_samples = prefill_end;
        }

        let pcm_path = source.path.clone();
        let total_src_samples = (source.frames as usize) * (PCM_CHANNELS as usize);
        let eof_c = eof.clone();
        let cancel_c = cancel.clone();

        let handle = thread::spawn(move || {
            let mut out_buf = Vec::with_capacity(16 * 1024);

            // Push remainder of in-memory head if available.
            if let Some(h) = head {
                while resume_src_samples < h.len() && !cancel_c.load(Ordering::Relaxed) {
                    let end = (resume_src_samples + 4096).min(h.len());
                    out_buf.clear();
                    resampler.process(&h[resume_src_samples..end], &mut out_buf);
                    if !push_all(&mut prod, &out_buf, &cancel_c) {
                        return;
                    }
                    resume_src_samples = end;
                }
            }

            // Stream remainder from decoded PCM file on disk.
            if resume_src_samples < total_src_samples
                && !cancel_c.load(Ordering::Relaxed)
                && let Ok(mut f) = File::open(&pcm_path)
                && f.seek(SeekFrom::Start((resume_src_samples * 4) as u64))
                    .is_ok()
            {
                let mut reader = BufReader::with_capacity(128 * 1024, f);
                let mut raw = vec![0u8; 32 * 1024];
                let mut f32s = Vec::with_capacity(8192);
                while !cancel_c.load(Ordering::Relaxed) {
                    match reader.read(&mut raw) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            f32s.clear();
                            for c in raw[..n].as_chunks::<4>().0 {
                                f32s.push(f32::from_le_bytes(*c));
                            }
                            out_buf.clear();
                            resampler.process(&f32s, &mut out_buf);
                            if !push_all(&mut prod, &out_buf, &cancel_c) {
                                return;
                            }
                        }
                    }
                }
            }

            if !cancel_c.load(Ordering::Relaxed) {
                out_buf.clear();
                resampler.finish(&mut out_buf);
                let _ = push_all(&mut prod, &out_buf, &cancel_c);
            }
            eof_c.store(true, Ordering::Release);
        });

        let slot = match which {
            Which::Main => self.main_slot.as_mut(),
            Which::Preview => self.preview_slot.as_mut(),
        };
        if let Some(slot) = slot {
            slot.reader_threads.push(handle);
        }

        Voice {
            tag,
            consumer: cons,
            eof,
            cancel,
            track_gain: gain_linear,
            track_gain_target: gain_linear,
            track_gain_step: 0.0,
            env: 1.0,
            env_target: 1.0,
            env_step: 0.0,
            retire_on_env_zero: false,
            retire_reason: crate::types::EndReason::Finished,
            position_frames: start_dst_frames,
            is_primary: false,
        }
    }
}

enum ThreadMsg {
    Cmd(Command),
    PreloadHead(Sha256, std::path::PathBuf),
    RetainHeads(HashSet<Sha256>),
    Shutdown,
}

/// Threaded handle to the live playback engine (`03` §2).
pub struct PlayerHandle {
    tx: mpsc::Sender<ThreadMsg>,
    events_rx: Mutex<mpsc::Receiver<PlayerEvent>>,
    main_atomics: Arc<MixerAtomics>,
    preview_atomics: Arc<MixerAtomics>,
    meter_atomics: Arc<MeterAtomics>,
    main_sample_rate: Arc<AtomicU64>,
    preview_sample_rate: Arc<AtomicU64>,
    paused_recovery_ms: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl PlayerHandle {
    /// Starts the player thread using real `cpal` hardware outputs.
    #[must_use]
    pub fn spawn_cpal(buffer_frames: Option<u32>) -> Self {
        Self::spawn_with_output(CpalOutput::new(buffer_frames))
    }

    /// Starts the player thread with a custom [`Output`] implementation.
    #[must_use]
    pub fn spawn_with_output<O: Output + 'static>(output: O) -> Self {
        let mut core = PlayerCore::new(output);
        let main_atomics = core.main_atomics.clone();
        let preview_atomics = core.preview_atomics.clone();
        let meter_atomics = core.meter_atomics.clone();
        let main_sample_rate = core.main_sample_rate.clone();
        let preview_sample_rate = core.preview_sample_rate.clone();
        let paused_recovery_ms = core.paused_recovery_ms.clone();

        let (tx, rx) = mpsc::channel::<ThreadMsg>();
        let (ev_tx, ev_rx) = mpsc::channel::<PlayerEvent>();

        let thread = thread::Builder::new()
            .name("loudnorm-live-player".into())
            .spawn(move || {
                loop {
                    match rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(ThreadMsg::Cmd(c)) => core.handle_command(c),
                        Ok(ThreadMsg::PreloadHead(sha, path)) => {
                            let _ = core.preload_head(sha, &path);
                        }
                        Ok(ThreadMsg::RetainHeads(keep)) => core.retain_heads(&keep),
                        Ok(ThreadMsg::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            break;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    for ev in core.drain_events() {
                        let _ = ev_tx.send(ev);
                    }
                }
            })
            .expect("spawn player thread");

        Self {
            tx,
            events_rx: Mutex::new(ev_rx),
            main_atomics,
            preview_atomics,
            meter_atomics,
            main_sample_rate,
            preview_sample_rate,
            paused_recovery_ms,
            thread: Some(thread),
        }
    }

    /// Sends a [`Command`] to the player thread without blocking on audio.
    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(ThreadMsg::Cmd(cmd));
    }

    /// Preloads the first 2 seconds of a ready track into memory.
    pub fn preload_head(&self, sha: Sha256, pcm_path: std::path::PathBuf) {
        let _ = self.tx.send(ThreadMsg::PreloadHead(sha, pcm_path));
    }

    /// Retains only heads in `keep`.
    pub fn retain_heads(&self, keep: HashSet<Sha256>) {
        let _ = self.tx.send(ThreadMsg::RetainHeads(keep));
    }

    /// Drains pending [`PlayerEvent`]s without blocking.
    #[must_use]
    pub fn drain_events(&self) -> Vec<PlayerEvent> {
        let mut out = Vec::new();
        if let Ok(rx) = self.events_rx.lock() {
            while let Ok(ev) = rx.try_recv() {
                out.push(ev);
            }
        }
        out
    }

    /// Lock-free atomic snapshot for UI playhead & meter rendering.
    #[must_use]
    pub fn snapshot(&self) -> PlayerSnapshot {
        let main_sr = self.main_sample_rate.load(Ordering::Relaxed).max(1);
        let prev_sr = self.preview_sample_rate.load(Ordering::Relaxed).max(1);
        let main_frames = self.main_atomics.position_frames.load(Ordering::Relaxed);
        let prev_frames = self.preview_atomics.position_frames.load(Ordering::Relaxed);
        let recovery_ms = self.paused_recovery_ms.load(Ordering::Relaxed);
        let (main_position, main_playing, main_paused) = if recovery_ms != u64::MAX {
            (Duration::from_millis(recovery_ms), true, true)
        } else {
            (
                Duration::from_secs_f64((main_frames as f64) / (main_sr as f64)),
                self.main_atomics.playing.load(Ordering::Relaxed),
                self.main_atomics.paused.load(Ordering::Relaxed),
            )
        };
        PlayerSnapshot {
            main_position,
            main_playing,
            main_paused,
            preview_position: Duration::from_secs_f64((prev_frames as f64) / (prev_sr as f64)),
            preview_playing: self.preview_atomics.playing.load(Ordering::Relaxed),
            meter: self.meter_atomics.load(),
            main_underruns: self.main_atomics.underrun_count.load(Ordering::Relaxed),
            preview_underruns: self.preview_atomics.underrun_count.load(Ordering::Relaxed),
        }
    }
}

impl Drop for PlayerHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(ThreadMsg::Shutdown);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

fn secs_to_frames(secs: f64, sr: u32) -> usize {
    (secs * f64::from(sr)).round().max(0.0) as usize
}

fn ms_to_frames(ms: f64, sr: u32) -> usize {
    ((ms / 1000.0) * f64::from(sr)).round().max(1.0) as usize
}

fn push_all(prod: &mut Producer<f32>, data: &[f32], cancel: &AtomicBool) -> bool {
    let mut i = 0;
    while i < data.len() {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        match prod.push(data[i]) {
            Ok(()) => i += 1,
            Err(_) => thread::sleep(Duration::from_millis(2)),
        }
    }
    true
}
