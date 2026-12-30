//! Test doubles (`03` §2 & §9): [`RecordingOutput`] drives the real [`crate::player::mixer::Mixer`]
//! deterministically without a sound card and records every sample per output device.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::player::output::{ActiveStream, ErrorFn, Output, OutputError, RenderFn, StreamInfo};
use crate::types::OutputId;

struct VirtualDevice {
    name: String,
    sample_rate: u32,
    channels: u16,
    render: Option<RenderFn>,
    on_error: Option<ErrorFn>,
    recorded: Vec<f32>,
}

/// Shared handle allowing tests to drive [`RecordingOutput`] streams and inspect recorded audio.
#[derive(Clone, Default)]
pub struct RecordingBank {
    devices: Arc<Mutex<HashMap<OutputId, VirtualDevice>>>,
}

impl RecordingBank {
    /// Registers a virtual output device with the given format.
    pub fn add_device(&self, id: &str, name: &str, sample_rate: u32, channels: u16) -> OutputId {
        let oid = OutputId(id.to_owned());
        self.devices.lock().unwrap().insert(
            oid.clone(),
            VirtualDevice {
                name: name.to_owned(),
                sample_rate,
                channels,
                render: None,
                on_error: None,
                recorded: Vec::new(),
            },
        );
        oid
    }

    /// Renders `total_frames` in `block_frames`-sized callbacks (e.g. 512) and appends to the recording.
    pub fn render_frames(&self, id: &OutputId, total_frames: usize, block_frames: usize) {
        let mut remaining = total_frames;
        let block = block_frames.max(1);
        while remaining > 0 {
            let n = remaining.min(block);
            let mut guard = self.devices.lock().unwrap();
            let dev = guard
                .get_mut(id)
                .unwrap_or_else(|| panic!("virtual device not found: {}", id.0));
            let ch = usize::from(dev.channels);
            let mut buf = vec![0.0f32; n * ch];
            if let Some(render) = dev.render.as_mut() {
                render(&mut buf, ch);
            }
            dev.recorded.extend_from_slice(&buf);
            remaining -= n;
        }
    }

    /// Invokes a single callback into `buf` without allocating inside this call (for no-alloc tests).
    pub fn render_into(&self, id: &OutputId, buf: &mut [f32]) {
        let mut guard = self.devices.lock().unwrap();
        if let Some(dev) = guard.get_mut(id) {
            let ch = usize::from(dev.channels);
            if let Some(render) = dev.render.as_mut() {
                render(buf, ch);
            }
        }
    }

    /// Simulates a hardware disconnect on `id`.
    pub fn simulate_disconnect(&self, id: &OutputId, message: &str) {
        let mut guard = self.devices.lock().unwrap();
        if let Some(dev) = guard.get_mut(id)
            && let Some(err_fn) = dev.on_error.as_mut()
        {
            err_fn(message.to_owned());
        }
    }

    /// Returns a clone of all interleaved samples recorded on `id`.
    #[must_use]
    pub fn recorded_samples(&self, id: &OutputId) -> Vec<f32> {
        self.devices
            .lock()
            .unwrap()
            .get(id)
            .map(|d| d.recorded.clone())
            .unwrap_or_default()
    }

    /// Clears recorded samples on `id`.
    pub fn clear_recording(&self, id: &OutputId) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.recorded.clear();
        }
    }

    /// Returns `true` if `id` currently has an open stream.
    #[must_use]
    pub fn is_open(&self, id: &OutputId) -> bool {
        self.devices
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|d| d.render.is_some())
    }
}

struct RecordingStreamGuard {
    bank: RecordingBank,
    id: OutputId,
}

impl ActiveStream for RecordingStreamGuard {}

impl Drop for RecordingStreamGuard {
    fn drop(&mut self) {
        if let Some(dev) = self.bank.devices.lock().unwrap().get_mut(&self.id) {
            dev.render = None;
            dev.on_error = None;
        }
    }
}

/// Deterministic test [`Output`] backed by [`RecordingBank`].
pub struct RecordingOutput {
    bank: RecordingBank,
}

impl RecordingOutput {
    #[must_use]
    pub fn new() -> (Self, RecordingBank) {
        let bank = RecordingBank::default();
        (Self { bank: bank.clone() }, bank)
    }
}

impl Output for RecordingOutput {
    fn device_sample_rate(&self, id: &OutputId) -> Option<u32> {
        self.bank
            .devices
            .lock()
            .unwrap()
            .get(id)
            .map(|d| d.sample_rate)
    }

    fn open(
        &mut self,
        id: &OutputId,
        render: RenderFn,
        on_error: ErrorFn,
    ) -> Result<(StreamInfo, Box<dyn ActiveStream>), OutputError> {
        let mut guard = self.bank.devices.lock().unwrap();
        let dev = guard
            .get_mut(id)
            .ok_or_else(|| OutputError::NotFound(id.0.clone()))?;
        dev.render = Some(render);
        dev.on_error = Some(on_error);
        let info = StreamInfo {
            sample_rate: dev.sample_rate,
            channels: dev.channels,
            device_name: dev.name.clone(),
        };
        Ok((
            info,
            Box::new(RecordingStreamGuard {
                bank: self.bank.clone(),
                id: id.clone(),
            }),
        ))
    }
}
