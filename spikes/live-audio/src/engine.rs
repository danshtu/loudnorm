use crate::decode::{CACHE_CHANNELS, CACHE_SAMPLE_RATE, DecodedTrack};
use crate::resample::StereoResampler;
use crate::wav::WavWriterF32;
use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, HostId, OutputCallbackInfo, Stream, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_VOICES: usize = 3;

#[derive(Debug, Clone)]
pub struct DeviceSummary {
    pub host: String,
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub sample_format: Option<String>,
    pub buffer_size_range: Option<String>,
    pub error: Option<String>,
}

pub fn list_all_devices() -> Vec<DeviceSummary> {
    let mut out = Vec::new();
    for host_id in cpal::available_hosts() {
        let host = match cpal::host_from_id(host_id) {
            Ok(h) => h,
            Err(e) => {
                out.push(DeviceSummary {
                    host: format!("{host_id:?}"),
                    id: String::new(),
                    name: format!("<host init failed: {e}>"),
                    is_default: false,
                    sample_rate: None,
                    channels: None,
                    sample_format: None,
                    buffer_size_range: None,
                    error: Some(e.to_string()),
                });
                continue;
            }
        };
        let default_id = host
            .default_output_device()
            .and_then(|d| d.id().ok())
            .map(|id| id.to_string());

        let devices = match host.output_devices() {
            Ok(d) => d,
            Err(e) => {
                out.push(DeviceSummary {
                    host: format!("{host_id:?}"),
                    id: String::new(),
                    name: format!("<output_devices failed: {e}>"),
                    is_default: false,
                    sample_rate: None,
                    channels: None,
                    sample_format: None,
                    buffer_size_range: None,
                    error: Some(e.to_string()),
                });
                continue;
            }
        };

        for dev in devices {
            let id = dev
                .id()
                .map(|i| i.to_string())
                .unwrap_or_else(|_| "<no id>".into());
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| "<unknown>".into());
            let is_default = default_id.as_deref() == Some(id.as_str());
            match dev.default_output_config() {
                Ok(cfg) => {
                    out.push(DeviceSummary {
                        host: format!("{host_id:?}"),
                        id,
                        name,
                        is_default,
                        sample_rate: Some(cfg.sample_rate()),
                        channels: Some(cfg.channels()),
                        sample_format: Some(format!("{:?}", cfg.sample_format())),
                        buffer_size_range: Some(format!("{:?}", cfg.buffer_size())),
                        error: None,
                    });
                }
                Err(e) => {
                    out.push(DeviceSummary {
                        host: format!("{host_id:?}"),
                        id,
                        name,
                        is_default,
                        sample_rate: None,
                        channels: None,
                        sample_format: None,
                        buffer_size_range: None,
                        error: Some(e.to_string()),
                    });
                }
            }
        }
    }
    out
}

/// Find a named output device by exact DeviceId or case-insensitive substring of its name.
/// Never falls back to `default_output_device()`.
pub fn find_device(spec: &str, host_filter: Option<HostId>) -> Result<(HostId, Device, String, String)> {
    let hosts: Vec<HostId> = match host_filter {
        Some(h) => vec![h],
        None => cpal::available_hosts(),
    };
    let mut matches = Vec::new();
    for host_id in hosts {
        let Ok(host) = cpal::host_from_id(host_id) else {
            continue;
        };
        let Ok(devices) = host.output_devices() else {
            continue;
        };
        for dev in devices {
            let id = dev.id().map(|i| i.to_string()).unwrap_or_default();
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_default();
            if id == spec {
                return Ok((host_id, dev, id, name));
            }
            if name.to_lowercase().contains(&spec.to_lowercase()) {
                matches.push((host_id, dev, id, name));
            }
        }
    }
    match matches.len() {
        0 => bail!("no output device matched '{spec}'. Run `live-audio devices` to list devices."),
        1 => Ok(matches.remove(0)),
        _ => {
            let list: Vec<String> = matches
                .iter()
                .map(|(_, _, id, name)| format!("  {id}  ({name})"))
                .collect();
            bail!(
                "multiple devices matched '{spec}':\n{}\nPass the exact device ID.",
                list.join("\n")
            );
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LaunchMetric {
    pub track_idx: usize,
    pub trigger_to_cb_us: u64,
    pub cb_to_dac_us: u64,
    pub total_us: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct CallbackEvent {
    pub kind: CbEventKind,
    pub track_idx: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CbEventKind {
    Continued,
    Ended,
}

struct Voice {
    track_idx: usize,
    consumer: Consumer<f32>,
    eof: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    gain: f32,
    target_gain: f32,
    gain_step: f32,
    fade_out_on_done: bool,
    trigger_time: Option<Instant>,
    /// True for the primary voice that can trigger a follower on EOF.
    is_primary: bool,
}

impl Voice {
    fn start_fade(&mut self, target: f32, frames: usize, stop_at_target: bool) {
        self.target_gain = target;
        let frames = frames.max(1) as f32;
        self.gain_step = (target - self.gain) / frames;
        self.fade_out_on_done = stop_at_target;
    }

    fn next_gain(&mut self) -> (f32, bool) {
        if (self.gain - self.target_gain).abs() <= self.gain_step.abs() || self.gain_step == 0.0 {
            self.gain = self.target_gain;
            self.gain_step = 0.0;
            return (self.gain, self.fade_out_on_done && self.gain <= 1e-6);
        }
        self.gain += self.gain_step;
        (self.gain, false)
    }
}

enum CallbackCmd {
    Launch {
        voice: Voice,
        crossfade_frames: usize,
        cut_frames: usize,
    },
    SetFollower(Option<Voice>),
    TogglePause {
        fade_frames: usize,
    },
    Stop {
        fade_frames: usize,
    },
}

struct MixerState {
    voices: [Option<Voice>; MAX_VOICES],
    follower: Option<Voice>,
    paused: bool,
    pause_gain: f32,
    pause_target: f32,
    pause_step: f32,
    master_gain: f32,
    cmd_rx: Consumer<CallbackCmd>,
    retire_tx: Producer<Voice>,
    metric_tx: Producer<LaunchMetric>,
    event_tx: Producer<CallbackEvent>,
    rec_tx: Option<Producer<f32>>,
    underruns: Arc<AtomicU64>,
    callbacks: Arc<AtomicU64>,
    active_track: Arc<AtomicU64>, // u64::MAX when none
}

impl MixerState {
    fn retire(&mut self, voice: Voice) {
        voice.cancel.store(true, Ordering::Relaxed);
        // Send back to player thread so audio callback never deallocates.
        let _ = self.retire_tx.push(voice);
    }

    fn handle_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                CallbackCmd::Launch {
                    voice,
                    crossfade_frames,
                    cut_frames,
                } => {
                    // Unpause on launch.
                    self.paused = false;
                    self.pause_gain = 1.0;
                    self.pause_target = 1.0;
                    self.pause_step = 0.0;

                    // Clear any staged follower when launching a new track.
                    if let Some(old_f) = self.follower.take() {
                        self.retire(old_f);
                    }

                    // Fade out existing voices; mark them non-primary.
                    for slot in &mut self.voices {
                        if let Some(v) = slot.as_mut() {
                            v.is_primary = false;
                            v.start_fade(0.0, crossfade_frames, true);
                        }
                    }

                    // Find an empty slot, or cut the quietest / oldest non-primary voice.
                    let mut target_slot = None;
                    for (i, slot) in self.voices.iter().enumerate() {
                        if slot.is_none() {
                            target_slot = Some(i);
                            break;
                        }
                    }
                    let idx = match target_slot {
                        Some(i) => i,
                        None => {
                            // Evict the voice with the lowest current gain.
                            let mut min_i = 0;
                            let mut min_g = f32::MAX;
                            for (i, slot) in self.voices.iter().enumerate() {
                                if let Some(v) = slot {
                                    if v.gain < min_g {
                                        min_g = v.gain;
                                        min_i = i;
                                    }
                                }
                            }
                            if let Some(mut old) = self.voices[min_i].take() {
                                old.start_fade(0.0, cut_frames, true);
                                self.retire(old);
                            }
                            min_i
                        }
                    };
                    self.active_track
                        .store(voice.track_idx as u64, Ordering::Relaxed);
                    self.voices[idx] = Some(voice);
                }
                CallbackCmd::SetFollower(new_f) => {
                    if let Some(old_f) = self.follower.take() {
                        self.retire(old_f);
                    }
                    self.follower = new_f;
                }
                CallbackCmd::TogglePause { fade_frames } => {
                    self.paused = !self.paused;
                    self.pause_target = if self.paused { 0.0 } else { 1.0 };
                    self.pause_step =
                        (self.pause_target - self.pause_gain) / (fade_frames.max(1) as f32);
                }
                CallbackCmd::Stop { fade_frames } => {
                    if let Some(old_f) = self.follower.take() {
                        self.retire(old_f);
                    }
                    for slot in &mut self.voices {
                        if let Some(v) = slot.as_mut() {
                            v.is_primary = false;
                            v.start_fade(0.0, fade_frames, true);
                        }
                    }
                    self.paused = false;
                    self.pause_gain = 1.0;
                    self.pause_target = 1.0;
                    self.pause_step = 0.0;
                }
            }
        }
    }

    fn render(&mut self, out: &mut [f32], channels: usize, info: &OutputCallbackInfo) {
        let cb_now = Instant::now();
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        self.handle_commands();

        let ts = info.timestamp();
        let cb_to_dac_us = ts.playback.duration_since(ts.callback).as_micros() as u64;

        let frames = out.len() / channels;
        for f in 0..frames {
            // Advance pause ramp.
            let mut frozen = false;
            if (self.pause_gain - self.pause_target).abs() <= self.pause_step.abs()
                || self.pause_step == 0.0
            {
                self.pause_gain = self.pause_target;
                self.pause_step = 0.0;
                if self.paused && self.pause_gain <= 1e-6 {
                    frozen = true;
                }
            } else {
                self.pause_gain += self.pause_step;
            }

            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;

            if !frozen {
                for slot_idx in 0..MAX_VOICES {
                    let mut finished_primary = false;
                    let mut retire_slot = false;
                    let mut ended_track = None;

                    if let Some(v) = self.voices[slot_idx].as_mut() {
                        if let Some(trig) = v.trigger_time.take() {
                            let trig_to_cb = cb_now.duration_since(trig).as_micros() as u64;
                            let _ = self.metric_tx.push(LaunchMetric {
                                track_idx: v.track_idx,
                                trigger_to_cb_us: trig_to_cb,
                                cb_to_dac_us,
                                total_us: trig_to_cb + cb_to_dac_us,
                            });
                        }

                        if v.consumer.slots() >= 2 {
                            let l = v.consumer.pop().unwrap_or(0.0);
                            let r = v.consumer.pop().unwrap_or(0.0);
                            let (g, done_fade) = v.next_gain();
                            sum_l += l * g;
                            sum_r += r * g;
                            if done_fade {
                                retire_slot = true;
                                if v.is_primary {
                                    ended_track = Some(v.track_idx);
                                }
                            }
                        } else if v.eof.load(Ordering::Acquire) {
                            // Voice reached exact EOF.
                            if v.is_primary && self.follower.is_some() {
                                finished_primary = true;
                            } else {
                                retire_slot = true;
                                if v.is_primary {
                                    ended_track = Some(v.track_idx);
                                }
                            }
                        } else {
                            // Ring buffer underrun!
                            self.underruns.fetch_add(1, Ordering::Relaxed);
                        }
                    }

                    if finished_primary {
                        // Zero-gap Continue: promote follower on this exact frame!
                        if let Some(old) = self.voices[slot_idx].take() {
                            self.retire(old);
                        }
                        if let Some(mut next_v) = self.follower.take() {
                            next_v.is_primary = true;
                            next_v.gain = 1.0;
                            next_v.target_gain = 1.0;
                            next_v.gain_step = 0.0;
                            let next_idx = next_v.track_idx;
                            self.active_track.store(next_idx as u64, Ordering::Relaxed);
                            let _ = self.event_tx.push(CallbackEvent {
                                kind: CbEventKind::Continued,
                                track_idx: next_idx,
                            });
                            if next_v.consumer.slots() >= 2 {
                                let l = next_v.consumer.pop().unwrap_or(0.0);
                                let r = next_v.consumer.pop().unwrap_or(0.0);
                                sum_l += l;
                                sum_r += r;
                            } else if !next_v.eof.load(Ordering::Acquire) {
                                self.underruns.fetch_add(1, Ordering::Relaxed);
                            }
                            self.voices[slot_idx] = Some(next_v);
                        }
                    } else if retire_slot {
                        if let Some(old) = self.voices[slot_idx].take() {
                            self.retire(old);
                        }
                        if let Some(t) = ended_track {
                            self.active_track.store(u64::MAX, Ordering::Relaxed);
                            let _ = self.event_tx.push(CallbackEvent {
                                kind: CbEventKind::Ended,
                                track_idx: t,
                            });
                        }
                    }
                }
            }

            let scale = self.master_gain * self.pause_gain;
            let l = (sum_l * scale).clamp(-1.0, 1.0);
            let r = (sum_r * scale).clamp(-1.0, 1.0);

            let base = f * channels;
            if channels >= 1 {
                out[base] = l;
            }
            if channels >= 2 {
                out[base + 1] = r;
            }
            for ch in 2..channels {
                out[base + ch] = 0.0;
            }

            if let Some(rec) = self.rec_tx.as_mut() {
                if rec.slots() >= 2 {
                    let _ = rec.push(l);
                    let _ = rec.push(r);
                }
            }
        }
    }
}

pub struct OutputHandle {
    _stream: Stream,
    pub device_id: String,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    cmd_tx: Producer<CallbackCmd>,
    retire_rx: Consumer<Voice>,
    metric_rx: Consumer<LaunchMetric>,
    event_rx: Consumer<CallbackEvent>,
    pub underruns: Arc<AtomicU64>,
    pub callbacks: Arc<AtomicU64>,
    pub active_track: Arc<AtomicU64>,
    pub stream_errors: Arc<Mutex<Vec<(Instant, String)>>>,
    rec_stop: Option<Arc<AtomicBool>>,
    rec_thread: Option<JoinHandle<Result<u64>>>,
    reader_handles: Vec<JoinHandle<()>>,
}

impl OutputHandle {
    pub fn open(
        device: &Device,
        device_id: String,
        device_name: String,
        gain_db: f32,
        buffer_frames: Option<u32>,
        record_path: Option<PathBuf>,
    ) -> Result<Self> {
        // Rule 1 (03 §3.4): always open with the device's CURRENT sample rate & channel count.
        let default_cfg = device
            .default_output_config()
            .context("query device default_output_config")?;
        let sample_rate = default_cfg.sample_rate();
        let channels = default_cfg.channels();
        let config = StreamConfig {
            channels,
            sample_rate,
            buffer_size: match buffer_frames {
                Some(n) => BufferSize::Fixed(n),
                None => BufferSize::Default,
            },
        };

        let (cmd_tx, cmd_rx) = RingBuffer::<CallbackCmd>::new(64);
        let (retire_tx, retire_rx) = RingBuffer::<Voice>::new(64);
        let (metric_tx, metric_rx) = RingBuffer::<LaunchMetric>::new(512);
        let (event_tx, event_rx) = RingBuffer::<CallbackEvent>::new(64);

        let (rec_tx, rec_stop, rec_thread) = if let Some(path) = record_path {
            let cap = (sample_rate as usize) * 2 * 4; // 4 seconds of stereo f32
            let (tx, mut rx) = RingBuffer::<f32>::new(cap);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_c = stop.clone();
            let mut writer = WavWriterF32::create(&path, sample_rate, 2)?;
            let handle = thread::spawn(move || -> Result<u64> {
                let mut chunk = Vec::with_capacity(8192);
                loop {
                    chunk.clear();
                    while chunk.len() < 8192 {
                        match rx.pop() {
                            Ok(s) => chunk.push(s),
                            Err(_) => break,
                        }
                    }
                    if !chunk.is_empty() {
                        writer.write_samples(&chunk)?;
                    } else if stop_c.load(Ordering::Acquire) {
                        break;
                    } else {
                        thread::sleep(Duration::from_millis(5));
                    }
                }
                // Drain remaining.
                chunk.clear();
                while let Ok(s) = rx.pop() {
                    chunk.push(s);
                }
                if !chunk.is_empty() {
                    writer.write_samples(&chunk)?;
                }
                writer.finalize()
            });
            (Some(tx), Some(stop), Some(handle))
        } else {
            (None, None, None)
        };

        let underruns = Arc::new(AtomicU64::new(0));
        let callbacks = Arc::new(AtomicU64::new(0));
        let active_track = Arc::new(AtomicU64::new(u64::MAX));
        let stream_errors: Arc<Mutex<Vec<(Instant, String)>>> = Arc::new(Mutex::new(Vec::new()));

        let mut mixer = MixerState {
            voices: [None, None, None],
            follower: None,
            paused: false,
            pause_gain: 1.0,
            pause_target: 1.0,
            pause_step: 0.0,
            master_gain: 10.0f32.powf(gain_db / 20.0),
            cmd_rx,
            retire_tx,
            metric_tx,
            event_tx,
            rec_tx,
            underruns: underruns.clone(),
            callbacks: callbacks.clone(),
            active_track: active_track.clone(),
        };

        let ch_usize = channels as usize;
        let errs_c = stream_errors.clone();
        let dev_name_err = device_name.clone();

        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], info: &OutputCallbackInfo| {
                    mixer.render(data, ch_usize, info);
                },
                move |err| {
                    let now = Instant::now();
                    eprintln!("[STREAM ERROR on '{dev_name_err}']: {err}");
                    if let Ok(mut g) = errs_c.lock() {
                        g.push((now, err.to_string()));
                    }
                },
                None,
            )
            .context("build_output_stream")?;

        stream.play().context("stream.play")?;

        Ok(Self {
            _stream: stream,
            device_id,
            device_name,
            sample_rate,
            channels,
            cmd_tx,
            retire_rx,
            metric_rx,
            event_rx,
            underruns,
            callbacks,
            active_track,
            stream_errors,
            rec_stop,
            rec_thread,
            reader_handles: Vec::new(),
        })
    }

    /// Reclaim retired voices and finished reader threads (off the audio thread).
    pub fn poll_cleanup(&mut self) {
        while let Ok(_old_voice) = self.retire_rx.pop() {
            // Dropped safely on control thread.
        }
        self.reader_handles.retain(|h| !h.is_finished());
    }

    pub fn drain_metrics(&mut self) -> Vec<LaunchMetric> {
        let mut out = Vec::new();
        while let Ok(m) = self.metric_rx.pop() {
            out.push(m);
        }
        out
    }

    pub fn drain_events(&mut self) -> Vec<CallbackEvent> {
        let mut out = Vec::new();
        while let Ok(e) = self.event_rx.pop() {
            out.push(e);
        }
        out
    }

    pub fn active_track(&self) -> Option<usize> {
        let v = self.active_track.load(Ordering::Relaxed);
        if v == u64::MAX { None } else { Some(v as usize) }
    }

    fn spawn_voice(
        &mut self,
        track_idx: usize,
        track: &DecodedTrack,
        trigger_time: Option<Instant>,
        ramp_ms: f32,
        is_primary: bool,
    ) -> Voice {
        // 2-second ring buffer at device sample rate.
        let ring_cap = (self.sample_rate as usize) * 2 * 2;
        let (mut prod, cons) = RingBuffer::<f32>::new(ring_cap);
        let eof = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));

        // Pre-fill up to 250 ms synchronously from in-memory head_samples so launch has 0 disk I/O wait.
        let mut resampler = StereoResampler::new(CACHE_SAMPLE_RATE, self.sample_rate);
        let head = track.head_samples.clone();
        let prefill_src_samples = ((CACHE_SAMPLE_RATE as usize) / 4 * CACHE_CHANNELS).min(head.len());
        let mut pre_out = Vec::with_capacity(prefill_src_samples + 64);
        resampler.process(&head[..prefill_src_samples], &mut pre_out);
        for &s in &pre_out {
            let _ = prod.push(s);
        }

        let pcm_path = track.pcm_path.clone();
        let total_samples = track.total_frames * CACHE_CHANNELS;
        let eof_c = eof.clone();
        let cancel_c = cancel.clone();

        let reader = thread::spawn(move || {
            let mut out_buf = Vec::with_capacity(16384);

            // 1. Push remainder of in-memory head_samples.
            let mut pos = prefill_src_samples;
            while pos < head.len() && !cancel_c.load(Ordering::Relaxed) {
                let end = (pos + 4096).min(head.len());
                out_buf.clear();
                resampler.process(&head[pos..end], &mut out_buf);
                if !push_all(&mut prod, &out_buf, &cancel_c) {
                    return;
                }
                pos = end;
            }

            // 2. Stream remaining PCM from decoded file on disk.
            if pos < total_samples && !cancel_c.load(Ordering::Relaxed) {
                if let Ok(mut f) = File::open(&pcm_path) {
                    if f.seek(SeekFrom::Start((pos * 4) as u64)).is_ok() {
                        let mut reader = BufReader::with_capacity(128 * 1024, f);
                        let mut raw = vec![0u8; 32 * 1024]; // 8192 f32s = 4096 stereo frames
                        let mut f32s = Vec::with_capacity(8192);
                        while !cancel_c.load(Ordering::Relaxed) {
                            match reader.read(&mut raw) {
                                Ok(0) => break,
                                Ok(n) => {
                                    f32s.clear();
                                    for c in raw[..n].chunks_exact(4) {
                                        f32s.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                                    }
                                    out_buf.clear();
                                    resampler.process(&f32s, &mut out_buf);
                                    if !push_all(&mut prod, &out_buf, &cancel_c) {
                                        return;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    }
                }
            }

            eof_c.store(true, Ordering::Release);
        });
        self.reader_handles.push(reader);

        let ramp_frames = ((self.sample_rate as f32) * (ramp_ms / 1000.0)).round() as usize;
        let (gain, target_gain, gain_step) = if ramp_frames > 0 {
            (0.0, 1.0, 1.0 / (ramp_frames as f32))
        } else {
            (1.0, 1.0, 0.0)
        };

        Voice {
            track_idx,
            consumer: cons,
            eof,
            cancel,
            gain,
            target_gain,
            gain_step,
            fade_out_on_done: false,
            trigger_time,
            is_primary,
        }
    }

    pub fn launch(
        &mut self,
        track_idx: usize,
        track: &DecodedTrack,
        trigger_time: Instant,
        crossfade_secs: f32,
        ramp_ms: f32,
    ) -> Result<()> {
        self.poll_cleanup();
        let voice = self.spawn_voice(track_idx, track, Some(trigger_time), ramp_ms, true);
        let crossfade_frames = ((self.sample_rate as f32) * crossfade_secs).round() as usize;
        let cut_frames = ((self.sample_rate as f32) * 0.030).round() as usize;
        self.cmd_tx
            .push(CallbackCmd::Launch {
                voice,
                crossfade_frames,
                cut_frames,
            })
            .map_err(|_| anyhow!("audio command queue full"))
    }

    pub fn set_follower(&mut self, next: Option<(usize, &DecodedTrack)>) -> Result<()> {
        self.poll_cleanup();
        let voice = next.map(|(idx, tr)| self.spawn_voice(idx, tr, None, 0.0, false));
        self.cmd_tx
            .push(CallbackCmd::SetFollower(voice))
            .map_err(|_| anyhow!("audio command queue full"))
    }

    pub fn toggle_pause(&mut self) -> Result<()> {
        let fade_frames = ((self.sample_rate as f32) * 0.010).round() as usize;
        self.cmd_tx
            .push(CallbackCmd::TogglePause { fade_frames })
            .map_err(|_| anyhow!("audio command queue full"))
    }

    pub fn stop(&mut self) -> Result<()> {
        let fade_frames = ((self.sample_rate as f32) * 0.010).round() as usize;
        self.cmd_tx
            .push(CallbackCmd::Stop { fade_frames })
            .map_err(|_| anyhow!("audio command queue full"))
    }

    pub fn finish_recording(mut self) -> Result<Option<u64>> {
        // Drop stream first so callback stops pushing to recorder.
        drop(self._stream);
        if let Some(stop) = self.rec_stop.take() {
            stop.store(true, Ordering::Release);
        }
        if let Some(h) = self.rec_thread.take() {
            let frames = h
                .join()
                .map_err(|_| anyhow!("recorder thread panicked"))??;
            return Ok(Some(frames));
        }
        Ok(None)
    }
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
