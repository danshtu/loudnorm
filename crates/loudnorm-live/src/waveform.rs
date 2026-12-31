//! Waveform overview data and versioned binary file format (`03` §4.2).
//!
//! One [`WaveformBucket`] per 1024 stereo frames (~21.3 ms at 48 kHz):
//! peak, RMS, and EBU R128 momentary loudness, 1 byte each (3 bytes/bucket).

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

/// Frames per waveform bucket at 48 kHz (~21.33 ms).
pub const BLOCK_FRAMES: usize = 1024;
/// File magic bytes (`"LNWF"`).
pub const WAVEFORM_MAGIC: [u8; 4] = *b"LNWF";
/// Current binary format version.
pub const WAVEFORM_VERSION: u16 = 1;
const HEADER_LEN: usize = 24;

/// Momentary loudness quantization floor (LUFS).
pub const MOMENTARY_MIN_LUFS: f64 = -70.0;
/// Momentary loudness quantization ceiling (LUFS).
pub const MOMENTARY_MAX_LUFS: f64 = 0.0;

/// One 1024-frame overview bucket (3 bytes on disk).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WaveformBucket {
    /// Linear peak amplitude quantized to `0..=255` (`0.0..=1.0`).
    pub peak: u8,
    /// Linear RMS amplitude quantized to `0..=255` (`0.0..=1.0`).
    pub rms: u8,
    /// EBU R128 momentary loudness quantized to `0..=255` (`-70.0..=0.0` LUFS).
    pub momentary: u8,
}

impl WaveformBucket {
    /// Quantizes linear peak, linear RMS, and EBU R128 momentary loudness (LUFS).
    #[must_use]
    pub fn from_metrics(peak: f32, rms: f32, momentary_lufs: f64) -> Self {
        Self {
            peak: quantize_unit(peak),
            rms: quantize_unit(rms),
            momentary: quantize_momentary(momentary_lufs),
        }
    }

    /// Converts the quantized momentary byte back to LUFS (`-70.0..=0.0`).
    #[must_use]
    pub fn momentary_lufs(&self) -> f32 {
        let t = f32::from(self.momentary) / 255.0;
        (MOMENTARY_MIN_LUFS as f32) + t * ((MOMENTARY_MAX_LUFS - MOMENTARY_MIN_LUFS) as f32)
    }
}

fn quantize_unit(v: f32) -> u8 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn quantize_momentary(lufs: f64) -> u8 {
    if !lufs.is_finite() || lufs <= MOMENTARY_MIN_LUFS {
        return 0;
    }
    let norm =
        ((lufs - MOMENTARY_MIN_LUFS) / (MOMENTARY_MAX_LUFS - MOMENTARY_MIN_LUFS)).clamp(0.0, 1.0);
    (norm * 255.0).round() as u8
}

/// Errors reading or writing a waveform file.
#[derive(Debug, thiserror::Error)]
pub enum WaveformError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid waveform file: {0}")]
    Invalid(&'static str),
    #[error("unsupported waveform version {0}")]
    UnsupportedVersion(u16),
}

/// Complete waveform overview for one track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waveform {
    pub sample_rate: u32,
    pub block_frames: u32,
    pub total_frames: u64,
    pub buckets: Vec<WaveformBucket>,
}

impl Waveform {
    /// Writes the waveform atomically to `path` via a sibling temp file + rename.
    pub fn save_atomic(&self, path: &Path) -> Result<(), WaveformError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = temp_sibling(path);
        let write_res = (|| -> io::Result<()> {
            let file = File::create(&tmp)?;
            let mut w = BufWriter::with_capacity(64 * 1024, file);
            let mut hdr = [0u8; HEADER_LEN];
            hdr[0..4].copy_from_slice(&WAVEFORM_MAGIC);
            hdr[4..6].copy_from_slice(&WAVEFORM_VERSION.to_le_bytes());
            // hdr[6..8] reserved = 0
            hdr[8..12].copy_from_slice(&self.sample_rate.to_le_bytes());
            hdr[12..16].copy_from_slice(&self.block_frames.to_le_bytes());
            hdr[16..24].copy_from_slice(&self.total_frames.to_le_bytes());
            w.write_all(&hdr)?;
            for b in &self.buckets {
                w.write_all(&[b.peak, b.rms, b.momentary])?;
            }
            w.flush()?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(WaveformError::Io(e));
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(WaveformError::Io(e));
        }
        Ok(())
    }

    /// Loads a waveform from `path`.
    pub fn load(path: &Path) -> Result<Self, WaveformError> {
        let mut f = File::open(path)?;
        let mut hdr = [0u8; HEADER_LEN];
        f.read_exact(&mut hdr)?;
        if hdr[0..4] != WAVEFORM_MAGIC {
            return Err(WaveformError::Invalid("bad magic"));
        }
        let version = u16::from_le_bytes([hdr[4], hdr[5]]);
        if version != WAVEFORM_VERSION {
            return Err(WaveformError::UnsupportedVersion(version));
        }
        let sample_rate = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        let block_frames = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
        let total_frames = u64::from_le_bytes([
            hdr[16], hdr[17], hdr[18], hdr[19], hdr[20], hdr[21], hdr[22], hdr[23],
        ]);
        if sample_rate == 0 || block_frames == 0 {
            return Err(WaveformError::Invalid("zero sample_rate or block_frames"));
        }
        let mut body = Vec::new();
        f.read_to_end(&mut body)?;
        if body.len() % 3 != 0 {
            return Err(WaveformError::Invalid("truncated bucket data"));
        }
        let mut buckets = Vec::with_capacity(body.len() / 3);
        for chunk in body.as_chunks::<3>().0 {
            buckets.push(WaveformBucket {
                peak: chunk[0],
                rms: chunk[1],
                momentary: chunk[2],
            });
        }
        Ok(Self {
            sample_rate,
            block_frames,
            total_frames,
            buckets,
        })
    }
}

fn temp_sibling(path: &Path) -> std::path::PathBuf {
    let mut name = path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    name.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_versioned_waveform_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wave");
        let wf = Waveform {
            sample_rate: 48_000,
            block_frames: BLOCK_FRAMES as u32,
            total_frames: 48_000 * 5,
            buckets: vec![
                WaveformBucket::from_metrics(0.0, 0.0, f64::NEG_INFINITY),
                WaveformBucket::from_metrics(0.5, 0.35, -18.0),
                WaveformBucket::from_metrics(1.0, 0.707, -6.0),
            ],
        };
        wf.save_atomic(&path).unwrap();
        let loaded = Waveform::load(&path).unwrap();
        assert_eq!(loaded, wf);
        assert!((loaded.buckets[1].momentary_lufs() - (-18.0)).abs() < 0.35);
    }

    #[test]
    fn rejects_unknown_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("future.wave");
        let mut raw = [0u8; HEADER_LEN];
        raw[0..4].copy_from_slice(&WAVEFORM_MAGIC);
        raw[4..6].copy_from_slice(&99u16.to_le_bytes());
        fs::write(&path, raw).unwrap();
        assert!(matches!(
            Waveform::load(&path),
            Err(WaveformError::UnsupportedVersion(99))
        ));
    }
}
