use anyhow::{Context, Result, bail};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Writes interleaved 32-bit IEEE float stereo WAV files.
pub struct WavWriterF32 {
    writer: BufWriter<File>,
    sample_rate: u32,
    channels: u16,
    data_bytes: u64,
}

impl WavWriterF32 {
    pub fn create(path: &Path, sample_rate: u32, channels: u16) -> Result<Self> {
        let file = File::create(path)
            .with_context(|| format!("create wav file {}", path.display()))?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);
        // Reserve 44-byte header (filled on finalize).
        writer.write_all(&[0u8; 44])?;
        Ok(Self {
            writer,
            sample_rate,
            channels,
            data_bytes: 0,
        })
    }

    pub fn write_samples(&mut self, samples: &[f32]) -> Result<()> {
        for &s in samples {
            self.writer.write_all(&s.to_le_bytes())?;
        }
        self.data_bytes += (samples.len() * 4) as u64;
        Ok(())
    }

    pub fn finalize(mut self) -> Result<u64> {
        self.writer.flush()?;
        let mut file = self.writer.into_inner().map_err(|e| e.into_error())?;
        let data_size = self.data_bytes.min(u32::MAX as u64) as u32;
        let riff_size = 36u32.saturating_add(data_size);
        let block_align = self.channels * 4;
        let byte_rate = self.sample_rate * (block_align as u32);

        let mut hdr = [0u8; 44];
        hdr[0..4].copy_from_slice(b"RIFF");
        hdr[4..8].copy_from_slice(&riff_size.to_le_bytes());
        hdr[8..12].copy_from_slice(b"WAVE");
        hdr[12..16].copy_from_slice(b"fmt ");
        hdr[16..20].copy_from_slice(&16u32.to_le_bytes()); // PCM/IEEE fmt chunk size
        hdr[20..22].copy_from_slice(&3u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
        hdr[22..24].copy_from_slice(&self.channels.to_le_bytes());
        hdr[24..28].copy_from_slice(&self.sample_rate.to_le_bytes());
        hdr[28..32].copy_from_slice(&byte_rate.to_le_bytes());
        hdr[32..34].copy_from_slice(&block_align.to_le_bytes());
        hdr[34..36].copy_from_slice(&32u16.to_le_bytes()); // bits per sample
        hdr[36..40].copy_from_slice(b"data");
        hdr[40..44].copy_from_slice(&data_size.to_le_bytes());

        file.seek(SeekFrom::Start(0))?;
        file.write_all(&hdr)?;
        file.flush()?;
        Ok(self.data_bytes / (4 * self.channels as u64))
    }
}

/// Read an f32 WAV file written by `WavWriterF32` back into (sample_rate, channels, samples).
pub fn read_wav_f32(path: &Path) -> Result<(u32, u16, Vec<f32>)> {
    let mut f = File::open(path)?;
    let mut hdr = [0u8; 44];
    f.read_exact(&mut hdr)?;
    if &hdr[0..4] != b"RIFF" || &hdr[8..12] != b"WAVE" {
        bail!("invalid WAV header");
    }
    let fmt = u16::from_le_bytes([hdr[20], hdr[21]]);
    if fmt != 3 {
        bail!("expected IEEE float WAV (format 3), got {fmt}");
    }
    let channels = u16::from_le_bytes([hdr[22], hdr[23]]);
    let sample_rate = u32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]);
    let mut raw = Vec::new();
    f.read_to_end(&mut raw)?;
    let mut samples = Vec::with_capacity(raw.len() / 4);
    for c in raw.chunks_exact(4) {
        samples.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    Ok((sample_rate, channels, samples))
}
