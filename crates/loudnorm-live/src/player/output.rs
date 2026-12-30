//! Audio output abstraction (`03` §3.4 & §3.5): `cpal` in the app,
//! [`crate::fake::RecordingOutput`] in tests.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Stream, StreamConfig};

use crate::types::OutputId;

/// Callback invoked by the output stream to fill `out` (`frames * channels` interleaved `f32`).
pub type RenderFn = Box<dyn FnMut(&mut [f32], usize) + Send + 'static>;

/// Callback invoked if the underlying audio device disconnects or errors.
pub type ErrorFn = Box<dyn FnMut(String) + Send + 'static>;

/// Hardware format of an opened output stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub device_name: String,
}

/// Information about an available output device on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: OutputId,
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub is_default: bool,
}

/// Errors opening an output stream.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutputError {
    #[error("output device not found: {0}")]
    NotFound(String),
    #[error("failed to query device config: {0}")]
    Config(String),
    #[error("failed to open output stream: {0}")]
    Stream(String),
}

/// Handle to a running audio stream; dropping it closes the stream.
pub trait ActiveStream: Send {}

/// Trait abstracting audio output creation (`03` §3.5).
pub trait Output: Send {
    /// Returns the device's current sample rate before opening, if known.
    fn device_sample_rate(&self, _id: &OutputId) -> Option<u32> {
        None
    }

    fn open(
        &mut self,
        id: &OutputId,
        render: RenderFn,
        on_error: ErrorFn,
    ) -> Result<(StreamInfo, Box<dyn ActiveStream>), OutputError>;
}

/// Lists all output devices across all available `cpal` hosts.
#[must_use]
pub fn list_output_devices() -> Vec<DeviceInfo> {
    let mut out = Vec::new();
    for host_id in cpal::available_hosts() {
        let Ok(host) = cpal::host_from_id(host_id) else {
            continue;
        };
        let default_id = host
            .default_output_device()
            .and_then(|d| d.id().ok())
            .map(|id| id.to_string());
        let Ok(devices) = host.output_devices() else {
            continue;
        };
        for dev in devices {
            let Ok(id) = dev.id() else {
                continue;
            };
            let id_str = id.to_string();
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| id_str.clone());
            let Ok(cfg) = dev.default_output_config() else {
                continue;
            };
            out.push(DeviceInfo {
                is_default: default_id.as_deref() == Some(id_str.as_str()),
                id: OutputId(id_str),
                name,
                sample_rate: cfg.sample_rate(),
                channels: cfg.channels(),
            });
        }
    }
    out
}

struct CpalStreamGuard {
    _stream: Stream,
}

impl ActiveStream for CpalStreamGuard {}

/// Real hardware audio output backed by `cpal 0.18.2`.
///
/// Follows D-56 strictly:
/// - Always opens a named device by stable [`OutputId`], never the system default.
/// - Always opens at the device's **current** sample rate and channel count
///   (`default_output_config()`), never changing hardware format.
#[derive(Debug, Default)]
pub struct CpalOutput {
    /// Optional fixed buffer size in frames (`None` uses the device's default).
    pub buffer_frames: Option<u32>,
}

impl CpalOutput {
    #[must_use]
    pub fn new(buffer_frames: Option<u32>) -> Self {
        Self { buffer_frames }
    }
}

impl Output for CpalOutput {
    fn device_sample_rate(&self, id: &OutputId) -> Option<u32> {
        for host_id in cpal::available_hosts() {
            let Ok(host) = cpal::host_from_id(host_id) else {
                continue;
            };
            let Ok(devices) = host.output_devices() else {
                continue;
            };
            for dev in devices {
                if dev.id().ok().is_some_and(|did| did.to_string() == id.0) {
                    return dev.default_output_config().ok().map(|c| c.sample_rate());
                }
            }
        }
        None
    }

    fn open(
        &mut self,
        id: &OutputId,
        mut render: RenderFn,
        mut on_error: ErrorFn,
    ) -> Result<(StreamInfo, Box<dyn ActiveStream>), OutputError> {
        let mut found = None;
        for host_id in cpal::available_hosts() {
            let Ok(host) = cpal::host_from_id(host_id) else {
                continue;
            };
            let Ok(devices) = host.output_devices() else {
                continue;
            };
            for dev in devices {
                if dev.id().ok().is_some_and(|did| did.to_string() == id.0) {
                    found = Some(dev);
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let dev = found.ok_or_else(|| OutputError::NotFound(id.0.clone()))?;
        let device_name = dev
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| id.0.clone());
        let default_cfg = dev
            .default_output_config()
            .map_err(|e| OutputError::Config(e.to_string()))?;
        let sample_rate = default_cfg.sample_rate();
        let channels = default_cfg.channels();
        let ch_usize = usize::from(channels);

        let config = StreamConfig {
            channels,
            sample_rate,
            buffer_size: match self.buffer_frames {
                Some(n) => BufferSize::Fixed(n),
                None => BufferSize::Default,
            },
        };

        let stream = dev
            .build_output_stream(
                config,
                move |data: &mut [f32], _info: &cpal::OutputCallbackInfo| {
                    render(data, ch_usize);
                },
                move |err| {
                    on_error(err.to_string());
                },
                None,
            )
            .map_err(|e| OutputError::Stream(e.to_string()))?;

        stream
            .play()
            .map_err(|e| OutputError::Stream(e.to_string()))?;

        Ok((
            StreamInfo {
                sample_rate,
                channels,
                device_name,
            },
            Box::new(CpalStreamGuard { _stream: stream }),
        ))
    }
}
