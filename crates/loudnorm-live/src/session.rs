//! Pure session reducer (`03` §6): state + [`Intent`] → updated state + `Vec<Effect>`.
//!
//! Zero audio, disk I/O, or clocks inside, so every rule in `02` and `03` §6 is
//! verified by fast deterministic unit and randomized invariant tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use loudnorm_core::engine::{LoudnormParams, Measurement, plan_gain};

use crate::types::{
    Color, Command, Direction, Effect, Follower, ImportError, ImportEvent, Intent, JumpTo,
    Loudness, PcmRef, PlayerEvent, SetId, Track, TrackId, TrackSource,
};

/// Fixed pad grid width (`05` §5).
pub const GRID_COLUMNS: usize = 6;
/// Maximum number of keyboard-accessible pads (1–6, Q–Y, A–H, Z–N; `02` §4.2).
pub const MAX_PAD_KEYS: usize = 24;

const DEFAULT_JUMP_SECS: f64 = 5.0;

/// The 5 distinct track colours from `04` §2 (no amber/orange, so neighbours always differ).
const COLOR_CYCLE: [Color; 5] = [
    Color::Blue,
    Color::Rose,
    Color::Teal,
    Color::Plum,
    Color::Grey,
];

/// Runtime readiness of a track in memory.
#[derive(Debug, Clone, PartialEq)]
pub enum TrackStatus {
    /// Importing/analyzing in the background (`fraction` in `0.0..=1.0` if known).
    Preparing { fraction: Option<f32> },
    /// Ready to play from its decoded PCM cache entry.
    Ready { pcm: PcmRef, damaged: bool },
    /// Audio file is missing on disk (needs Locate…).
    Missing,
    /// Import failed with a short reason.
    Failed(ImportError),
}

/// One track inside an in-memory [`SetState`].
#[derive(Debug, Clone, PartialEq)]
pub struct SessionTrack {
    pub track: Track,
    pub status: TrackStatus,
}

impl SessionTrack {
    #[must_use]
    pub fn id(&self) -> &TrackId {
        &self.track.id
    }

    #[must_use]
    pub fn is_ready(&self) -> bool {
        matches!(self.status, TrackStatus::Ready { .. }) && self.track.loudness.is_some()
    }

    #[must_use]
    pub fn pcm_ref(&self) -> Option<&PcmRef> {
        match &self.status {
            TrackStatus::Ready { pcm, .. } => Some(pcm),
            _ => None,
        }
    }
}

/// In-memory state of one set.
#[derive(Debug, Clone, PartialEq)]
pub struct SetState {
    pub id: SetId,
    pub name: String,
    pub tracks: Vec<SessionTrack>,
    /// The track lined up as Next in this set.
    pub next: Option<TrackId>,
    pub read_only: bool,
}

impl SetState {
    #[must_use]
    pub fn new(id: SetId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            tracks: Vec::new(),
            next: None,
            read_only: false,
        }
    }

    #[must_use]
    pub fn index_of(&self, id: &TrackId) -> Option<usize> {
        self.tracks.iter().position(|t| t.id() == id)
    }

    #[must_use]
    pub fn get(&self, id: &TrackId) -> Option<&SessionTrack> {
        self.tracks.iter().find(|t| t.id() == id)
    }

    #[must_use]
    pub fn get_mut(&mut self, id: &TrackId) -> Option<&mut SessionTrack> {
        self.tracks.iter_mut().find(|t| t.id() == id)
    }
}

/// Currently playing main track (may belong to a set other than `open_set`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayingState {
    pub set_id: SetId,
    pub track_id: TrackId,
    pub paused: bool,
    /// `false` after `FadeOut` or `Stop` (rule 10: prevents re-arming a follower while stopping).
    pub allow_continue: bool,
    /// Last known playback position for relative jumps (`JumpTo::RelativeSecs`).
    pub position: Duration,
}

/// Currently running preview (cue) track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewState {
    pub set_id: SetId,
    pub track_id: TrackId,
}

/// Complete pure session state (`03` §6).
#[derive(Debug, Clone)]
pub struct Session {
    pub sets: HashMap<SetId, SetState>,
    pub open_set: SetId,
    pub playing: Option<PlayingState>,
    pub preview: Option<PreviewState>,
    /// Whether a second audio output is configured for Preview (D-60).
    pub has_preview_output: bool,
    pub house_level_lufs: f64,
    pub peak_ceiling_db: f64,
    /// Last follower emitted to the player via `Command::SetFollower` (rule 9).
    emitted_follower: Option<Follower>,
    next_track_seq: u64,
    next_color_idx: usize,
}

impl Session {
    #[must_use]
    pub fn new(initial_set: SetState) -> Self {
        let open_id = initial_set.id.clone();
        let mut sets = HashMap::new();
        sets.insert(open_id.clone(), initial_set);
        Self {
            sets,
            open_set: open_id,
            playing: None,
            preview: None,
            has_preview_output: false,
            house_level_lufs: -18.0,
            peak_ceiling_db: -1.0,
            emitted_follower: None,
            next_track_seq: 1,
            next_color_idx: 0,
        }
    }

    #[must_use]
    pub fn current_set(&self) -> Option<&SetState> {
        self.sets.get(&self.open_set)
    }

    #[must_use]
    pub fn current_set_mut(&mut self) -> Option<&mut SetState> {
        self.sets.get_mut(&self.open_set)
    }

    /// Last follower state synchronized to the player (for rule 9 verification & UI).
    #[must_use]
    pub fn emitted_follower(&self) -> Option<&Follower> {
        self.emitted_follower.as_ref()
    }

    /// Computes the exact expected follower right now according to `03` §6 rules 8, 9, 10, 12.
    #[must_use]
    pub fn desired_follower(&self) -> Option<Follower> {
        let playing = self.playing.as_ref()?;
        if !playing.allow_continue {
            return None;
        }
        let set = self.sets.get(&playing.set_id)?;
        let idx = set.index_of(&playing.track_id)?;
        let cur = &set.tracks[idx];
        if !cur.track.continues {
            return None;
        }
        let next = set.tracks.get(idx + 1)?;
        if !next.is_ready() {
            return None;
        }
        let pcm = next.pcm_ref()?.clone();
        let gain_db = self.track_gain_db(next.track.loudness?);
        Some(Follower {
            track: next.id().clone(),
            source: pcm,
            gain_db,
        })
    }

    /// Plans linear playback gain for `loudness` at the current house level & peak ceiling (D-27).
    #[must_use]
    pub fn track_gain_db(&self, loudness: Loudness) -> f32 {
        let m = Measurement {
            input_i: loudness.integrated,
            input_tp: loudness.true_peak,
            ..Measurement::default()
        };
        let params = LoudnormParams {
            i: self.house_level_lufs,
            tp: self.peak_ceiling_db,
            lra: 11.0,
        };
        plan_gain(&m, &params).gain_db as f32
    }

    fn is_playing_track(&self, set_id: &SetId, track_id: &TrackId) -> bool {
        self.playing
            .as_ref()
            .is_some_and(|p| &p.set_id == set_id && &p.track_id == track_id)
    }

    /// Computes the next ready track after `from_idx` in `set_id`, wrapping around,
    /// never selecting the currently playing track (rules 4 & 5).
    fn next_ready_after(&self, set_id: &SetId, from_idx: usize) -> Option<TrackId> {
        let set = self.sets.get(set_id)?;
        let len = set.tracks.len();
        if len == 0 {
            return None;
        }
        for offset in 1..=len {
            let i = (from_idx + offset) % len;
            let t = &set.tracks[i];
            if t.is_ready() && !self.is_playing_track(set_id, t.id()) {
                return Some(t.id().clone());
            }
        }
        None
    }

    /// Ensures the last track in `set_id` never has `continues = true` (rule 12).
    fn enforce_last_track_not_continued(&mut self, set_id: &SetId) {
        if let Some(set) = self.sets.get_mut(set_id)
            && let Some(last) = set.tracks.last_mut()
        {
            last.track.continues = false;
        }
    }

    /// Ensures `set.next` is never the currently playing track and points to an existing track (rule 5).
    fn enforce_next_not_playing(&mut self, set_id: &SetId) {
        let Some(next_id) = self.sets.get(set_id).and_then(|s| s.next.clone()) else {
            return;
        };
        let idx = self.sets.get(set_id).and_then(|s| s.index_of(&next_id));
        match idx {
            None => {
                if let Some(set) = self.sets.get_mut(set_id) {
                    set.next = None;
                }
            }
            Some(i) if self.is_playing_track(set_id, &next_id) => {
                let replacement = self.next_ready_after(set_id, i);
                if let Some(set) = self.sets.get_mut(set_id) {
                    set.next = replacement;
                }
            }
            Some(_) => {}
        }
    }

    fn alloc_track_id(&mut self) -> TrackId {
        let n = self.next_track_seq;
        self.next_track_seq += 1;
        TrackId(format!("t{n}"))
    }

    fn next_color(&mut self) -> Color {
        let c = COLOR_CYCLE[self.next_color_idx % COLOR_CYCLE.len()];
        self.next_color_idx += 1;
        c
    }
}

/// Pure reducer (`03` §6): mutates `state` in response to `intent` and returns side effects.
pub fn reduce(state: &mut Session, intent: Intent) -> Vec<Effect> {
    let mut effects = Vec::new();
    let open_id = state.open_set.clone();

    match intent {
        Intent::PadKey(slot) => {
            if slot < MAX_PAD_KEYS {
                let target_id = state
                    .sets
                    .get(&open_id)
                    .and_then(|s| s.tracks.get(slot))
                    .map(|t| t.id().clone());
                if let Some(tid) = target_id {
                    launch_track(state, &open_id, &tid, &mut effects);
                }
            }
        }

        Intent::LaunchNext => {
            let next_id = state.sets.get(&open_id).and_then(|s| s.next.clone());
            if let Some(tid) = next_id {
                launch_track(state, &open_id, &tid, &mut effects);
            }
        }

        Intent::Select(track_id) => {
            // Rule 1: no playback effect. Rule 5: playing track can't be Next.
            if !state.is_playing_track(&open_id, &track_id)
                && let Some(set) = state.sets.get_mut(&open_id)
                && set.index_of(&track_id).is_some()
                && set.next.as_ref() != Some(&track_id)
            {
                set.next = Some(track_id);
                effects.push(Effect::SaveSet(open_id.clone()));
            }
        }

        Intent::MoveSelection(dir) => {
            // Rule 1: no playback effect. Rule 5: never land on playing track.
            if let Some(target) = compute_moved_selection(state, &open_id, dir)
                && let Some(set) = state.sets.get_mut(&open_id)
                && set.next.as_ref() != Some(&target)
            {
                set.next = Some(target);
                effects.push(Effect::SaveSet(open_id.clone()));
            }
        }

        Intent::PauseResume => {
            if let Some(playing) = state.playing.as_mut() {
                if playing.paused {
                    playing.paused = false;
                    effects.push(Effect::Player(Command::Resume));
                } else {
                    playing.paused = true;
                    effects.push(Effect::Player(Command::Pause));
                }
            }
        }

        Intent::FadeOut => {
            if let Some(playing) = state.playing.as_mut() {
                // Rule 10: FadeOut sets follower to none.
                playing.allow_continue = false;
                effects.push(Effect::Player(Command::FadeOut));
            }
        }

        Intent::Stop => {
            if let Some(playing) = state.playing.as_mut() {
                // Rule 10: Stop sets follower to none.
                playing.allow_continue = false;
                effects.push(Effect::Player(Command::Stop));
            }
        }

        Intent::Jump(target) => {
            if let Some(playing) = state.playing.clone() {
                let max_secs = state
                    .sets
                    .get(&playing.set_id)
                    .and_then(|s| s.get(&playing.track_id))
                    .and_then(|t| t.track.duration_ms)
                    .map(|ms| (ms as f64) / 1000.0);
                let to = match target {
                    JumpTo::Absolute(d) => d,
                    JumpTo::RelativeSecs(delta) => {
                        let cur = playing.position.as_secs_f64();
                        let delta = if delta == 0.0 {
                            DEFAULT_JUMP_SECS
                        } else {
                            delta
                        };
                        let raw = (cur + delta).max(0.0);
                        let clamped = match max_secs {
                            Some(max) => raw.min(max),
                            None => raw,
                        };
                        Duration::from_secs_f64(clamped)
                    }
                };
                if let Some(p) = state.playing.as_mut() {
                    p.position = to;
                }
                // Rule 10: Jumping keeps follower.
                effects.push(Effect::Player(Command::Jump { to }));
            }
        }

        Intent::TogglePreview => {
            // D-60: No preview without a second output device.
            if state.has_preview_output {
                let selected = state.sets.get(&open_id).and_then(|s| s.next.clone());
                if let Some(ref cur_prev) = state.preview {
                    // If previewing the currently selected track (or nothing selected), stop preview.
                    let same = selected
                        .as_ref()
                        .is_some_and(|sid| cur_prev.set_id == open_id && &cur_prev.track_id == sid);
                    if same || selected.is_none() {
                        state.preview = None;
                        effects.push(Effect::Player(Command::PreviewStop));
                    } else if let Some(tid) = selected {
                        start_preview(state, &open_id, &tid, Duration::ZERO, &mut effects);
                    }
                } else if let Some(tid) = selected {
                    start_preview(state, &open_id, &tid, Duration::ZERO, &mut effects);
                }
            }
        }

        Intent::PreviewJump(from) => {
            if state.has_preview_output
                && let Some(prev) = state.preview.clone()
            {
                start_preview(state, &prev.set_id, &prev.track_id, from, &mut effects);
            }
        }

        Intent::OpenSet(set_id) => {
            // Rule 1 & Rule 6: Opening another set changes neither playing track nor preview.
            if state.sets.contains_key(&set_id) {
                state.open_set = set_id.clone();
                state.enforce_last_track_not_continued(&set_id);
                state.enforce_next_not_playing(&set_id);
            }
        }

        Intent::NewSet => {
            // Rule 1: no playback effect.
            effects.push(Effect::CreateSet);
        }

        Intent::DuplicateSet => {
            // Rule 1: no playback effect.
            effects.push(Effect::DuplicateSet(open_id.clone()));
        }

        Intent::RenameSet(new_name) => {
            // Rule 1: no playback effect.
            let clean = new_name.trim().to_owned();
            if !clean.is_empty()
                && let Some(set) = state.sets.get_mut(&open_id)
                && !set.read_only
            {
                set.name = clean;
                effects.push(Effect::SaveSet(open_id.clone()));
            }
        }

        Intent::CopyLinkedIn => {
            // Rule 1: no playback effect.
            effects.push(Effect::CopyLinkedIn(open_id.clone()));
        }

        Intent::OpenFromDisk(path) => {
            // Rule 1: no playback effect.
            effects.push(Effect::OpenFromDisk(path));
        }

        Intent::AddFiles(paths) => {
            let is_read_only = state.sets.get(&open_id).is_none_or(|s| s.read_only);
            if !is_read_only && !paths.is_empty() {
                for path in paths {
                    let tid = state.alloc_track_id();
                    let color = state.next_color();
                    let name = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "Track".into());
                    let st = SessionTrack {
                        track: Track {
                            id: tid.clone(),
                            name,
                            color,
                            continues: false,
                            source: TrackSource::Linked(path.clone()),
                            sha256: None,
                            duration_ms: None,
                            loudness: None,
                            extra: serde_json::Map::new(),
                        },
                        status: TrackStatus::Preparing { fraction: None },
                    };
                    if let Some(set) = state.sets.get_mut(&open_id) {
                        set.tracks.push(st);
                    }
                    effects.push(Effect::Import {
                        set: open_id.clone(),
                        track: tid,
                        path,
                    });
                }
                effects.push(Effect::SaveSet(open_id.clone()));
            }
        }

        Intent::Locate(track_id, new_path) => {
            if let Some(set) = state.sets.get_mut(&open_id)
                && !set.read_only
                && let Some(t) = set.get_mut(&track_id)
            {
                t.track.source = TrackSource::Linked(new_path.clone());
                t.status = TrackStatus::Preparing { fraction: None };
                effects.push(Effect::Import {
                    set: open_id.clone(),
                    track: track_id,
                    path: new_path,
                });
                effects.push(Effect::SaveSet(open_id.clone()));
            }
        }

        Intent::Move(track_id, target_idx) => {
            // Rule 1: no playback effect (other than SetFollower of rule 9).
            // Rule 12: moving a marked track to last removes its mark.
            if let Some(set) = state.sets.get_mut(&open_id)
                && !set.read_only
                && let Some(from_idx) = set.index_of(&track_id)
            {
                let clamped = target_idx.min(set.tracks.len().saturating_sub(1));
                if from_idx != clamped {
                    let item = set.tracks.remove(from_idx);
                    set.tracks.insert(clamped, item);
                    effects.push(Effect::SaveSet(open_id.clone()));
                }
            }
            state.enforce_last_track_not_continued(&open_id);
        }

        Intent::RenameTrack(track_id, new_name) => {
            let clean = new_name.trim().to_owned();
            if !clean.is_empty()
                && let Some(set) = state.sets.get_mut(&open_id)
                && !set.read_only
                && let Some(t) = set.get_mut(&track_id)
            {
                t.track.name = clean;
                effects.push(Effect::SaveSet(open_id.clone()));
            }
        }

        Intent::Recolor(track_id, color) => {
            if let Some(set) = state.sets.get_mut(&open_id)
                && !set.read_only
                && let Some(t) = set.get_mut(&track_id)
            {
                t.track.color = color;
                effects.push(Effect::SaveSet(open_id.clone()));
            }
        }

        Intent::Remove(track_id) => {
            // Rule 8: removing the playing track doesn't stop it; it then has nothing to continue into.
            // Rule 12: if the previous track becomes last, its Continue mark is cleared.
            let mut removed_idx = None;
            let mut was_preparing = false;
            if let Some(set) = state.sets.get_mut(&open_id)
                && !set.read_only
                && let Some(idx) = set.index_of(&track_id)
            {
                was_preparing = matches!(set.tracks[idx].status, TrackStatus::Preparing { .. });
                set.tracks.remove(idx);
                removed_idx = Some(idx);
            }
            if let Some(idx) = removed_idx {
                if was_preparing {
                    effects.push(Effect::CancelImport {
                        track: track_id.clone(),
                    });
                }
                if let Some(set) = state.sets.get(&open_id)
                    && set.next.as_ref() == Some(&track_id)
                {
                    // Pick a valid replacement Next (never the playing track).
                    let replacement = if set.tracks.is_empty() {
                        None
                    } else {
                        let start = idx.min(set.tracks.len() - 1);
                        let candidate = &set.tracks[start];
                        if candidate.is_ready() && !state.is_playing_track(&open_id, candidate.id())
                        {
                            Some(candidate.id().clone())
                        } else {
                            state.next_ready_after(&open_id, start)
                        }
                    };
                    if let Some(set_m) = state.sets.get_mut(&open_id) {
                        set_m.next = replacement;
                    }
                }
                state.enforce_last_track_not_continued(&open_id);
                effects.push(Effect::SaveSet(open_id.clone()));
            }
        }

        Intent::ToggleContinue(track_id) => {
            // Rule 12: the last track of a set is never marked.
            if let Some(set) = state.sets.get_mut(&open_id)
                && !set.read_only
                && let Some(idx) = set.index_of(&track_id)
                && idx + 1 < set.tracks.len()
            {
                set.tracks[idx].track.continues = !set.tracks[idx].track.continues;
                effects.push(Effect::SaveSet(open_id.clone()));
            }
            state.enforce_last_track_not_continued(&open_id);
        }

        Intent::Player(ev) => match ev {
            PlayerEvent::Started { .. } => {}
            PlayerEvent::Continued { from: _, to } => {
                // Rule 11: when a track continues and the follower was Next, Next moves on
                // as in rule 4. Otherwise Next is unchanged. If the follower was being previewed,
                // the preview stops.
                if let Some(playing) = state.playing.as_mut() {
                    playing.track_id = to.clone();
                    playing.paused = false;
                    playing.allow_continue = true;
                    playing.position = Duration::ZERO;
                }
                let playing_set_id = state.playing.as_ref().map(|p| p.set_id.clone());
                if let Some(pset) = playing_set_id {
                    let was_next = state.sets.get(&pset).and_then(|s| s.next.as_ref()) == Some(&to);
                    if was_next
                        && let Some(idx) = state.sets.get(&pset).and_then(|s| s.index_of(&to))
                    {
                        let new_next = state.next_ready_after(&pset, idx);
                        if let Some(s) = state.sets.get_mut(&pset) {
                            s.next = new_next;
                        }
                    }
                    // Stop preview if the continued track was being previewed.
                    if state
                        .preview
                        .as_ref()
                        .is_some_and(|pr| pr.set_id == pset && pr.track_id == to)
                    {
                        state.preview = None;
                        effects.push(Effect::Player(Command::PreviewStop));
                    }
                    // Also check open set in case open_set == pset.
                    state.enforce_next_not_playing(&pset);
                }
            }
            PlayerEvent::Ended { track, why: _ } => {
                if state.playing.as_ref().is_some_and(|p| p.track_id == track) {
                    state.playing = None;
                }
            }
            PlayerEvent::PreviewEnded { track } => {
                if state.preview.as_ref().is_some_and(|p| p.track_id == track) {
                    state.preview = None;
                }
            }
            PlayerEvent::OutputLost { which, .. } => match which {
                crate::types::Which::Main => {
                    if let Some(p) = state.playing.as_mut() {
                        p.paused = true;
                    }
                }
                crate::types::Which::Preview => {
                    state.preview = None;
                }
            },
            PlayerEvent::OutputReady { .. } | PlayerEvent::Underrun { .. } => {}
        },

        Intent::Import(ev) => match ev {
            ImportEvent::Progress { track, fraction } => {
                for set in state.sets.values_mut() {
                    if let Some(t) = set.get_mut(&track)
                        && matches!(t.status, TrackStatus::Preparing { .. })
                    {
                        t.status = TrackStatus::Preparing { fraction };
                    }
                }
            }
            ImportEvent::Ready { track, analysis } => {
                let mut touched_set = None;
                for (sid, set) in &mut state.sets {
                    if let Some(t) = set.get_mut(&track) {
                        t.track.sha256 = Some(analysis.sha256);
                        t.track.duration_ms = Some((analysis.frames * 1000) / 48_000);
                        t.track.loudness = Some(Loudness {
                            integrated: analysis.integrated_lufs,
                            true_peak: analysis.true_peak_dbtp,
                        });
                        t.status = TrackStatus::Ready {
                            pcm: PcmRef {
                                sha256: analysis.sha256,
                                path: PathBuf::new(),
                                frames: analysis.frames,
                            },
                            damaged: analysis.damaged,
                        };
                        touched_set = Some(sid.clone());
                        break;
                    }
                }
                if let Some(sid) = touched_set {
                    // If the set had no Next yet and this track isn't playing, line it up.
                    let need_next = state.sets.get(&sid).is_some_and(|s| s.next.is_none());
                    if need_next
                        && !state.is_playing_track(&sid, &track)
                        && let Some(set) = state.sets.get_mut(&sid)
                    {
                        set.next = Some(track);
                    }
                    effects.push(Effect::SaveSet(sid));
                }
            }
            ImportEvent::Failed { track, reason } => {
                for set in state.sets.values_mut() {
                    if let Some(t) = set.get_mut(&track) {
                        t.status = match reason {
                            ImportError::Unreadable(_) => TrackStatus::Missing,
                            other => TrackStatus::Failed(other),
                        };
                        break;
                    }
                }
            }
        },
    }

    // Rule 5 safeguard on the open set.
    let cur_open = state.open_set.clone();
    state.enforce_next_not_playing(&cur_open);

    // Rule 9: Always keep the player's follower up to date with at most one SetFollower effect.
    let desired = state.desired_follower();
    if desired != state.emitted_follower {
        state.emitted_follower = desired.clone();
        effects.push(Effect::Player(Command::SetFollower(desired)));
    }

    effects
}

fn launch_track(
    state: &mut Session,
    set_id: &SetId,
    track_id: &TrackId,
    effects: &mut Vec<Effect>,
) {
    // Rule 3: Launching the track already playing does nothing.
    if state.is_playing_track(set_id, track_id) {
        return;
    }
    let Some((idx, pcm, loudness, was_next)) = state.sets.get(set_id).and_then(|set| {
        let idx = set.index_of(track_id)?;
        let st = &set.tracks[idx];
        // Rule 3: Launching a track that isn't ready does nothing.
        if !st.is_ready() {
            return None;
        }
        let pcm = st.pcm_ref()?.clone();
        let loudness = st.track.loudness?;
        let was_next = set.next.as_ref() == Some(track_id);
        Some((idx, pcm, loudness, was_next))
    }) else {
        return;
    };

    let gain_db = state.track_gain_db(loudness);

    // Rule 7: Launching the previewed track stops its preview. No other launch does.
    if state
        .preview
        .as_ref()
        .is_some_and(|p| &p.set_id == set_id && &p.track_id == track_id)
    {
        state.preview = None;
        effects.push(Effect::Player(Command::PreviewStop));
    }

    state.playing = Some(PlayingState {
        set_id: set_id.clone(),
        track_id: track_id.clone(),
        paused: false,
        allow_continue: true,
        position: Duration::ZERO,
    });

    effects.push(Effect::Player(Command::Launch {
        track: track_id.clone(),
        source: pcm,
        gain_db,
    }));

    // Rule 4: After launching Next, Next moves to the following ready track (wrapping).
    // After launching any other track, Next is unchanged.
    if was_next {
        let new_next = state.next_ready_after(set_id, idx);
        if let Some(set) = state.sets.get_mut(set_id) {
            set.next = new_next;
        }
        effects.push(Effect::SaveSet(set_id.clone()));
    }
}

fn start_preview(
    state: &mut Session,
    set_id: &SetId,
    track_id: &TrackId,
    from: Duration,
    effects: &mut Vec<Effect>,
) {
    let Some((pcm, loudness)) = state.sets.get(set_id).and_then(|set| {
        let st = set.get(track_id)?;
        if !st.is_ready() {
            return None;
        }
        Some((st.pcm_ref()?.clone(), st.track.loudness?))
    }) else {
        return;
    };
    let gain_db = state.track_gain_db(loudness);
    state.preview = Some(PreviewState {
        set_id: set_id.clone(),
        track_id: track_id.clone(),
    });
    effects.push(Effect::Player(Command::PreviewStart {
        track: track_id.clone(),
        source: pcm,
        gain_db,
        from,
    }));
}

fn compute_moved_selection(state: &Session, set_id: &SetId, dir: Direction) -> Option<TrackId> {
    let set = state.sets.get(set_id)?;
    let len = set.tracks.len();
    if len == 0 {
        return None;
    }

    // If nothing is currently selected as Next, pick the first non-playing track.
    let Some(cur) = set.next.as_ref().and_then(|id| set.index_of(id)) else {
        return set
            .tracks
            .iter()
            .find(|t| !state.is_playing_track(set_id, t.id()))
            .map(|t| t.id().clone());
    };

    let step: isize = match dir {
        Direction::Left => -1,
        Direction::Right => 1,
        Direction::Up => -(GRID_COLUMNS as isize),
        Direction::Down => GRID_COLUMNS as isize,
    };

    // Walk in direction `step` until we land on an in-bounds track that isn't playing.
    let mut cand = (cur as isize) + step;
    while cand >= 0 && (cand as usize) < len {
        let idx = cand as usize;
        let tid = set.tracks[idx].id();
        if !state.is_playing_track(set_id, tid) {
            return Some(tid.clone());
        }
        cand += step;
    }

    // Partial-row fallback for Down in grid view: if there is a row below `cur`
    // that doesn't reach `cur`'s column, land on its nearest non-playing track.
    if dir == Direction::Down {
        let next_row_start = ((cur / GRID_COLUMNS) + 1) * GRID_COLUMNS;
        if next_row_start < len {
            let row_end = (next_row_start + GRID_COLUMNS).min(len);
            for idx in (next_row_start..row_end).rev() {
                let tid = set.tracks[idx].id();
                if !state.is_playing_track(set_id, tid) {
                    return Some(tid.clone());
                }
            }
        }
    }

    None
}
