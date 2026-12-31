//! Lock-free, zero-allocation real-time audio callback mixer (`03` §3.2 & §3.3).
//!
//! Runs strictly on the audio thread (or deterministically in `RecordingOutput`).
//! Never allocates, locks, logs, reads files, or drops heap-owning [`Voice`]s:
//! retired voices are sent back to the player thread via `retire_tx`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rtrb::{Consumer, Producer};

use crate::player::limiter::{DEFAULT_CEILING_DB, LookAheadLimiter};
use crate::player::meter::{MeterAtomics, OutputMeter};
use crate::types::EndReason;

/// At most 3 concurrent voices on main (`03` §3.2), plus 1 extra slot so an
/// evicted 4th voice completes its smooth 30 ms fade-out without clicking.
const VOICE_SLOTS: usize = 4;
const MAX_ACTIVE_VOICES: usize = 3;

/// Compact numeric tag assigned by the player thread to identify each track
/// without passing heap-allocated `TrackId` strings into the audio callback.
pub type VoiceTag = u64;

/// One active track stream inside the mixer.
pub struct Voice {
    pub tag: VoiceTag,
    pub consumer: Consumer<f32>,
    pub eof: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    /// Linear track gain (`10^(gain_db/20)`).
    pub track_gain: f32,
    pub track_gain_target: f32,
    pub track_gain_step: f32,
    /// Envelope gain (`0.0..=1.0`) for launch, crossfade, jump, fade-out, stop.
    pub env: f32,
    pub env_target: f32,
    pub env_step: f32,
    pub retire_on_env_zero: bool,
    pub retire_reason: EndReason,
    /// Position of this voice in frames at `sample_rate`.
    pub position_frames: u64,
    /// `true` for the current foreground voice (tracks position & triggers follower on EOF).
    pub is_primary: bool,
}

impl Voice {
    pub fn start_env_ramp(
        &mut self,
        target: f32,
        frames: usize,
        retire_at_zero: bool,
        reason: EndReason,
    ) {
        self.env_target = target;
        let n = frames.max(1) as f32;
        self.env_step = (target - self.env) / n;
        self.retire_on_env_zero = retire_at_zero;
        self.retire_reason = reason;
    }

    pub fn set_track_gain_ramp(&mut self, target_linear: f32, frames: usize) {
        self.track_gain_target = target_linear;
        let n = frames.max(1) as f32;
        self.track_gain_step = (target_linear - self.track_gain) / n;
    }

    #[inline]
    fn step_env(&mut self) -> (f32, bool) {
        if self.env_step == 0.0 || (self.env_target - self.env).abs() <= self.env_step.abs() {
            self.env = self.env_target;
            self.env_step = 0.0;
            return (self.env, self.retire_on_env_zero && self.env <= 1e-6);
        }
        self.env += self.env_step;
        (self.env, false)
    }

    #[inline]
    fn step_track_gain(&mut self) -> f32 {
        if self.track_gain_step == 0.0
            || (self.track_gain_target - self.track_gain).abs() <= self.track_gain_step.abs()
        {
            self.track_gain = self.track_gain_target;
            self.track_gain_step = 0.0;
        } else {
            self.track_gain += self.track_gain_step;
        }
        self.track_gain
    }
}

/// Commands pushed from the player thread into the audio callback (`rtrb`).
pub enum MixerCmd {
    Launch {
        voice: Voice,
        crossfade_frames: usize,
        fade_in_new: bool,
        launch_ramp_frames: usize,
        cut_frames: usize,
    },
    Jump {
        voice: Voice,
        fade_frames: usize,
    },
    SetFollower(Option<Voice>),
    SetGain {
        gain_linear: f32,
        ramp_frames: usize,
    },
    Pause {
        fade_frames: usize,
    },
    Resume {
        fade_frames: usize,
    },
    FadeOut {
        fade_frames: usize,
    },
    Stop {
        fade_frames: usize,
    },
}

/// Lock-free `Copy` events pushed from the audio callback back to the player thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerEvent {
    Started { tag: VoiceTag },
    Continued { from: VoiceTag, to: VoiceTag },
    Ended { tag: VoiceTag, reason: EndReason },
    Underrun,
}

/// Shared atomics updated each callback for UI position/playhead polling (`03` §3.5).
pub struct MixerAtomics {
    pub position_frames: AtomicU64,
    pub active_tag: AtomicU64,
    pub playing: AtomicBool,
    pub paused: AtomicBool,
    pub underrun_count: AtomicU64,
}

impl MixerAtomics {
    pub const NO_TAG: u64 = u64::MAX;

    #[must_use]
    pub fn new() -> Self {
        Self {
            position_frames: AtomicU64::new(0),
            active_tag: AtomicU64::new(Self::NO_TAG),
            playing: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            underrun_count: AtomicU64::new(0),
        }
    }
}

impl Default for MixerAtomics {
    fn default() -> Self {
        Self::new()
    }
}

/// Real-time audio callback state (main or preview).
pub struct Mixer {
    voices: [Option<Voice>; VOICE_SLOTS],
    follower: Option<Voice>,
    paused: bool,
    pause_gain: f32,
    pause_target: f32,
    pause_step: f32,
    cmd_rx: Consumer<MixerCmd>,
    retire_tx: Producer<Voice>,
    event_tx: Producer<MixerEvent>,
    atomics: Arc<MixerAtomics>,
    limiter: Option<LookAheadLimiter>,
    meter: Option<OutputMeter>,
}

impl Mixer {
    /// Creates a new mixer. Main passes `enable_limiter = true` and `Some(meter_atomics)`;
    /// preview may disable the limiter/meter if desired.
    #[must_use]
    pub fn new(
        sample_rate: u32,
        cmd_rx: Consumer<MixerCmd>,
        retire_tx: Producer<Voice>,
        event_tx: Producer<MixerEvent>,
        atomics: Arc<MixerAtomics>,
        enable_limiter: bool,
        meter_atomics: Option<Arc<MeterAtomics>>,
    ) -> Self {
        let limiter =
            enable_limiter.then(|| LookAheadLimiter::new(sample_rate, DEFAULT_CEILING_DB));
        let meter = meter_atomics.map(|a| OutputMeter::new(sample_rate, a));
        Self {
            voices: [None, None, None, None],
            follower: None,
            paused: false,
            pause_gain: 1.0,
            pause_target: 1.0,
            pause_step: 0.0,
            cmd_rx,
            retire_tx,
            event_tx,
            atomics,
            limiter,
            meter,
        }
    }

    #[inline]
    fn retire(&mut self, voice: Voice) {
        voice.cancel.store(true, Ordering::Relaxed);
        // Push back to player thread so audio callback NEVER drops/deallocates a Voice.
        let _ = self.retire_tx.push(voice);
    }

    fn clear_follower(&mut self) {
        if let Some(f) = self.follower.take() {
            self.retire(f);
        }
    }

    fn any_voice_active(&self) -> bool {
        self.voices.iter().any(Option::is_some)
    }

    fn count_active_voices(&self) -> usize {
        self.voices.iter().filter(|s| s.is_some()).count()
    }

    fn handle_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                MixerCmd::Launch {
                    mut voice,
                    crossfade_frames,
                    fade_in_new,
                    launch_ramp_frames,
                    cut_frames,
                } => {
                    let was_playing_unpaused = self.any_voice_active() && !self.paused;

                    // If paused, drop any paused voices cleanly (03 §3.2: "a paused track is dropped").
                    if self.paused {
                        for i in 0..VOICE_SLOTS {
                            if let Some(old) = self.voices[i].take() {
                                let was_p = old.is_primary;
                                let tag = old.tag;
                                self.retire(old);
                                if was_p {
                                    let _ = self.event_tx.push(MixerEvent::Ended {
                                        tag,
                                        reason: EndReason::Replaced,
                                    });
                                }
                            }
                        }
                        self.paused = false;
                        self.pause_gain = 1.0;
                        self.pause_target = 1.0;
                        self.pause_step = 0.0;
                    } else {
                        // Fade out existing voices over crossfade_frames.
                        for slot in &mut self.voices {
                            if let Some(v) = slot.as_mut() {
                                if v.is_primary {
                                    v.is_primary = false;
                                }
                                v.start_env_ramp(0.0, crossfade_frames, true, EndReason::Replaced);
                            }
                        }
                    }

                    // New launch clears any previously staged follower.
                    self.clear_follower();

                    // Configure new voice's attack ramp (03 §3.2):
                    // - From silence (or paused): full level at once (5 ms ramp against clicks).
                    // - While something plays: 5 ms ramp, or crossfade_frames if `fade_in` is on.
                    let in_frames = if was_playing_unpaused && fade_in_new {
                        crossfade_frames.max(launch_ramp_frames)
                    } else {
                        launch_ramp_frames
                    };
                    if in_frames > 0 {
                        voice.env = 0.0;
                        voice.start_env_ramp(1.0, in_frames, false, EndReason::Finished);
                    } else {
                        voice.env = 1.0;
                        voice.env_target = 1.0;
                        voice.env_step = 0.0;
                    }
                    voice.is_primary = true;

                    // Enforce MAX_ACTIVE_VOICES: if already >= MAX_ACTIVE_VOICES, accelerate the
                    // oldest (quietest) non-primary voice to a 30 ms cut fade.
                    if self.count_active_voices() >= MAX_ACTIVE_VOICES {
                        let mut victim = None;
                        let mut min_env = f32::MAX;
                        for (i, slot) in self.voices.iter().enumerate() {
                            if let Some(v) = slot
                                && !v.is_primary
                                && v.env < min_env
                            {
                                min_env = v.env;
                                victim = Some(i);
                            }
                        }
                        if let Some(idx) = victim
                            && let Some(v) = self.voices[idx].as_mut()
                        {
                            v.start_env_ramp(0.0, cut_frames, true, EndReason::Replaced);
                        }
                    }

                    let tag = voice.tag;
                    let pos = voice.position_frames;
                    self.insert_voice(voice);
                    self.atomics.active_tag.store(tag, Ordering::Relaxed);
                    self.atomics.position_frames.store(pos, Ordering::Relaxed);
                    self.atomics.playing.store(true, Ordering::Relaxed);
                    self.atomics.paused.store(false, Ordering::Relaxed);
                    let _ = self.event_tx.push(MixerEvent::Started { tag });
                }

                MixerCmd::Jump {
                    mut voice,
                    fade_frames,
                } => {
                    // 10 ms fade-out on old primary, 10 ms fade-in on new voice; keeps follower (03 §3.2).
                    for slot in &mut self.voices {
                        if let Some(v) = slot.as_mut()
                            && v.is_primary
                        {
                            v.is_primary = false;
                            v.start_env_ramp(0.0, fade_frames, true, EndReason::Replaced);
                        }
                    }
                    voice.env = 0.0;
                    voice.start_env_ramp(1.0, fade_frames, false, EndReason::Finished);
                    voice.is_primary = true;
                    let pos = voice.position_frames;
                    let tag = voice.tag;
                    self.insert_voice(voice);
                    self.atomics.active_tag.store(tag, Ordering::Relaxed);
                    self.atomics.position_frames.store(pos, Ordering::Relaxed);
                }

                MixerCmd::SetFollower(new_f) => {
                    self.clear_follower();
                    self.follower = new_f;
                }

                MixerCmd::SetGain {
                    gain_linear,
                    ramp_frames,
                } => {
                    for slot in &mut self.voices {
                        if let Some(v) = slot.as_mut() {
                            v.set_track_gain_ramp(gain_linear, ramp_frames);
                        }
                    }
                    if let Some(f) = self.follower.as_mut() {
                        f.track_gain = gain_linear;
                        f.track_gain_target = gain_linear;
                        f.track_gain_step = 0.0;
                    }
                }

                MixerCmd::Pause { fade_frames } => {
                    if self.any_voice_active() && !self.paused {
                        self.paused = true;
                        self.pause_target = 0.0;
                        self.pause_step =
                            (self.pause_target - self.pause_gain) / (fade_frames.max(1) as f32);
                        self.atomics.paused.store(true, Ordering::Relaxed);
                    }
                }

                MixerCmd::Resume { fade_frames } => {
                    if self.any_voice_active() && self.paused {
                        self.paused = false;
                        self.pause_target = 1.0;
                        self.pause_step =
                            (self.pause_target - self.pause_gain) / (fade_frames.max(1) as f32);
                        self.atomics.paused.store(false, Ordering::Relaxed);
                    }
                }

                MixerCmd::FadeOut { fade_frames } => {
                    // FadeOut clears follower (03 §6 rule 10).
                    self.clear_follower();
                    if self.paused {
                        self.stop_all_immediately(EndReason::FadedOut);
                    } else {
                        for slot in &mut self.voices {
                            if let Some(v) = slot.as_mut() {
                                v.start_env_ramp(0.0, fade_frames, true, EndReason::FadedOut);
                            }
                        }
                    }
                }

                MixerCmd::Stop { fade_frames } => {
                    // Stop clears follower (03 §6 rule 10).
                    self.clear_follower();
                    if self.paused {
                        self.stop_all_immediately(EndReason::Stopped);
                    } else {
                        for slot in &mut self.voices {
                            if let Some(v) = slot.as_mut() {
                                v.start_env_ramp(0.0, fade_frames, true, EndReason::Stopped);
                            }
                        }
                    }
                }
            }
        }
    }

    fn stop_all_immediately(&mut self, reason: EndReason) {
        for i in 0..VOICE_SLOTS {
            if let Some(v) = self.voices[i].take() {
                let was_p = v.is_primary;
                let tag = v.tag;
                self.retire(v);
                if was_p {
                    let _ = self.event_tx.push(MixerEvent::Ended { tag, reason });
                }
            }
        }
        self.paused = false;
        self.pause_gain = 1.0;
        self.pause_target = 1.0;
        self.pause_step = 0.0;
        self.atomics
            .active_tag
            .store(MixerAtomics::NO_TAG, Ordering::Relaxed);
        self.atomics.playing.store(false, Ordering::Relaxed);
        self.atomics.paused.store(false, Ordering::Relaxed);
    }

    fn insert_voice(&mut self, voice: Voice) {
        for slot in &mut self.voices {
            if slot.is_none() {
                *slot = Some(voice);
                return;
            }
        }
        // All 4 slots full (extreme burst): evict the quietest non-primary voice.
        let mut min_i = 0;
        let mut min_env = f32::MAX;
        for (i, slot) in self.voices.iter().enumerate() {
            if let Some(v) = slot
                && !v.is_primary
                && v.env < min_env
            {
                min_env = v.env;
                min_i = i;
            }
        }
        if let Some(old) = self.voices[min_i].take() {
            self.retire(old);
        }
        self.voices[min_i] = Some(voice);
    }

    /// Renders `out` (`frames * channels` interleaved `f32` samples) with zero allocations.
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        self.handle_commands();

        let frames = out.len().checked_div(channels).unwrap_or(0);
        let mut underrun_in_block = false;

        for f in 0..frames {
            // Advance pause ramp; when completely paused (pause_gain == 0), freeze voices & fades.
            let frozen = if self.pause_step == 0.0
                || (self.pause_target - self.pause_gain).abs() <= self.pause_step.abs()
            {
                self.pause_gain = self.pause_target;
                self.pause_step = 0.0;
                self.paused && self.pause_gain <= 1e-6
            } else {
                self.pause_gain += self.pause_step;
                false
            };

            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;

            if !frozen {
                for slot_idx in 0..VOICE_SLOTS {
                    let mut promote_follower = false;
                    let mut retire_now = false;
                    let mut ended_info: Option<(VoiceTag, EndReason)> = None;

                    if let Some(v) = self.voices[slot_idx].as_mut() {
                        if v.consumer.slots() >= 2 {
                            let l = v.consumer.pop().unwrap_or(0.0);
                            let r = v.consumer.pop().unwrap_or(0.0);
                            let (env, done_fade) = v.step_env();
                            let tg = v.step_track_gain();
                            let g = env * tg;
                            sum_l += l * g;
                            sum_r += r * g;
                            v.position_frames += 1;
                            if v.is_primary {
                                self.atomics
                                    .position_frames
                                    .store(v.position_frames, Ordering::Relaxed);
                            }
                            if done_fade {
                                retire_now = true;
                                if v.is_primary {
                                    ended_info = Some((v.tag, v.retire_reason));
                                }
                            }
                        } else if v.eof.load(Ordering::Acquire) {
                            if v.is_primary && self.follower.is_some() {
                                promote_follower = true;
                            } else {
                                retire_now = true;
                                if v.is_primary {
                                    ended_info = Some((v.tag, EndReason::Finished));
                                }
                            }
                        } else {
                            // Ring buffer underrun.
                            underrun_in_block = true;
                            self.atomics.underrun_count.fetch_add(1, Ordering::Relaxed);
                        }
                    }

                    if promote_follower {
                        let from_tag = if let Some(old) = self.voices[slot_idx].take() {
                            let t = old.tag;
                            self.retire(old);
                            t
                        } else {
                            MixerAtomics::NO_TAG
                        };
                        if let Some(mut next_v) = self.follower.take() {
                            // Zero-gap Continue: start on THIS exact frame at full level!
                            next_v.is_primary = true;
                            next_v.env = 1.0;
                            next_v.env_target = 1.0;
                            next_v.env_step = 0.0;
                            let to_tag = next_v.tag;
                            if next_v.consumer.slots() >= 2 {
                                let l = next_v.consumer.pop().unwrap_or(0.0);
                                let r = next_v.consumer.pop().unwrap_or(0.0);
                                let tg = next_v.step_track_gain();
                                sum_l += l * tg;
                                sum_r += r * tg;
                                next_v.position_frames += 1;
                            } else if !next_v.eof.load(Ordering::Acquire) {
                                underrun_in_block = true;
                                self.atomics.underrun_count.fetch_add(1, Ordering::Relaxed);
                            }
                            self.atomics.active_tag.store(to_tag, Ordering::Relaxed);
                            self.atomics
                                .position_frames
                                .store(next_v.position_frames, Ordering::Relaxed);
                            let _ = self.event_tx.push(MixerEvent::Continued {
                                from: from_tag,
                                to: to_tag,
                            });
                            self.voices[slot_idx] = Some(next_v);
                        }
                    } else if retire_now {
                        if let Some(old) = self.voices[slot_idx].take() {
                            self.retire(old);
                        }
                        if let Some((tag, reason)) = ended_info {
                            self.atomics
                                .active_tag
                                .store(MixerAtomics::NO_TAG, Ordering::Relaxed);
                            self.atomics.playing.store(false, Ordering::Relaxed);
                            self.atomics.paused.store(false, Ordering::Relaxed);
                            let _ = self.event_tx.push(MixerEvent::Ended { tag, reason });
                        }
                    }
                }
            }

            let mut out_l = sum_l * self.pause_gain;
            let mut out_r = sum_r * self.pause_gain;

            if let Some(lim) = self.limiter.as_mut() {
                (out_l, out_r) = lim.process_frame(out_l, out_r);
            }

            if let Some(m) = self.meter.as_mut() {
                m.process_frame(out_l, out_r);
            }

            let base = f * channels;
            if channels >= 1 {
                out[base] = out_l;
            }
            if channels >= 2 {
                out[base + 1] = out_r;
            }
            for ch in 2..channels {
                out[base + ch] = 0.0;
            }
        }

        if let Some(m) = self.meter.as_ref() {
            m.publish();
        }
        if underrun_in_block {
            let _ = self.event_tx.push(MixerEvent::Underrun);
        }
    }
}
