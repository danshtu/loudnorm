//! How long a file says its audio is, from headers that neither a cut nor
//! appended junk can change (P6 review).
//!
//! Overwrite-original tolerates decoder errors only when they come from
//! data appended after the audio ([`super::Measurement::decode_errors_tail_only`]),
//! and refuses a file that decodes shorter than it says
//! ([`super::Measurement::decoded_secs`]). Both need a length written in the
//! file's own header, near its start:
//!
//! - **MP3:** the Xing/Info header's frame count. No such header → unknown.
//! - **FLAC:** STREAMINFO's total sample count (0 → unknown).
//! - **WAV:** the `data` chunk's size over the `fmt ` block size (PCM,
//!   float, A-law, μ-law and extensible). RF64/BW64, a streaming size
//!   (0 or `0xFFFFFFFF`) or another codec → unknown.
//! - **AIFF/AIFC:** the `COMM` chunk's sample-frame count and rate.
//! - **MP4/M4A:** the `mvhd` duration over its timescale.
//! - **Every other format** (ADTS AAC, Ogg, Opus, WMA, …): unknown. FFmpeg's
//!   own duration is no use: it follows the file size for WAV and ADTS
//!   (a WAV cut at half "lasts" half as long) and falls back to a bitrate
//!   estimate for MP3 with junk appended (103 s for a 20 s file).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The declared audio length of `path` in seconds, or `None` if the file
/// does not declare one in a header the end of the file cannot change.
/// `probe` names the container (ffprobe's `format_name`).
pub fn declared_duration(path: &Path, probe: &super::Probe) -> Option<f64> {
    let format = probe.format_name.split(',').next().unwrap_or_default();
    // Checked before opening: opening a FIFO would block.
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let secs = match format {
        "mp3" => {
            let skip = id3v2_size(&mut file)?;
            let head = read_at(&mut file, skip, 64 * 1024)?;
            let at = first_mp3_frame(&head)?;
            xing_duration(&head[at..])
        }
        "flac" => {
            let skip = id3v2_size(&mut file)?;
            let head = read_at(&mut file, skip, 64)?;
            head.starts_with(b"fLaC").then(|| flac_streaminfo(&head))?
        }
        "wav" => wav_duration(&mut file),
        "aiff" => aiff_duration(&mut file),
        "mov" => mp4_duration(&mut file),
        _ => None,
    }?;
    (secs.is_finite() && secs > 0.0).then_some(secs)
}

/// Up to `len` bytes at `pos` (fewer at the end of the file).
fn read_at(file: &mut File, pos: u64, len: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(pos)).ok()?;
    let mut buf = Vec::with_capacity(len);
    file.take(len as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// The size of an ID3v2 tag at the start of the file (0 if none).
fn id3v2_size(file: &mut File) -> Option<u64> {
    let h = read_at(file, 0, 10)?;
    if h.len() < 10 || &h[..3] != b"ID3" {
        return Some(0);
    }
    let size = h[6..10]
        .iter()
        .fold(0u64, |acc, &b| (acc << 7) | u64::from(b & 0x7f));
    let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
    Some(10 + size + footer)
}

/// The total length STREAMINFO declares (it follows the `fLaC` marker).
fn flac_streaminfo(head: &[u8]) -> Option<f64> {
    let block = head.get(4..8)?;
    if block[0] & 0x7f != 0 {
        return None; // STREAMINFO must come first
    }
    let si = head.get(8..8 + 34)?;
    let rate = (u32::from(si[10]) << 12) | (u32::from(si[11]) << 4) | (u32::from(si[12]) >> 4);
    let total = (u64::from(si[13] & 0x0f) << 32)
        | (u64::from(si[14]) << 24)
        | (u64::from(si[15]) << 16)
        | (u64::from(si[16]) << 8)
        | u64::from(si[17]);
    (rate > 0 && total > 0).then(|| total as f64 / f64::from(rate))
}

/// One MPEG audio Layer III frame header.
struct Mp3Header {
    mpeg1: bool,
    sample_rate: u32,
    mono: bool,
}

fn mp3_header(b: &[u8]) -> Option<Mp3Header> {
    let b = b.get(..4)?;
    if b[0] != 0xff || b[1] & 0xe0 != 0xe0 {
        return None;
    }
    let version = (b[1] >> 3) & 3; // 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5
    let layer = (b[1] >> 1) & 3; // 1 = Layer III
    let bitrate = b[2] >> 4;
    let rate = (b[2] >> 2) & 3;
    if version == 1 || layer != 1 || bitrate == 0 || bitrate == 15 || rate == 3 {
        return None;
    }
    let base = [44_100, 48_000, 32_000][usize::from(rate)];
    let sample_rate = match version {
        3 => base,
        2 => base / 2,
        _ => base / 4,
    };
    Some(Mp3Header {
        mpeg1: version == 3,
        sample_rate,
        mono: b[3] >> 6 == 3,
    })
}

fn first_mp3_frame(head: &[u8]) -> Option<usize> {
    (0..head.len().saturating_sub(4)).find(|&i| mp3_header(&head[i..]).is_some())
}

/// Frames × samples per frame / rate, from the first frame's Xing or Info
/// header.
fn xing_duration(frame: &[u8]) -> Option<f64> {
    let h = mp3_header(frame)?;
    let side = match (h.mpeg1, h.mono) {
        (true, true) => 17,
        (true, false) => 32,
        (false, true) => 9,
        (false, false) => 17,
    };
    let tag = frame.get(4 + side..4 + side + 12)?;
    if &tag[..4] != b"Xing" && &tag[..4] != b"Info" {
        return None;
    }
    let flags = u32::from_be_bytes(tag[4..8].try_into().ok()?);
    if flags & 1 == 0 {
        return None; // no frame count
    }
    let frames = u32::from_be_bytes(tag[8..12].try_into().ok()?);
    let per_frame = if h.mpeg1 { 1152.0 } else { 576.0 };
    (frames > 0).then(|| f64::from(frames) * per_frame / f64::from(h.sample_rate))
}

/// Walks RIFF-style chunks (`id`, 32-bit size, padded to even) from `pos`
/// to `end`, calling `visit(file, id, body_pos, size)` until it returns
/// `Some`.
fn walk_chunks<T>(
    file: &mut File,
    mut pos: u64,
    end: u64,
    big_endian: bool,
    mut visit: impl FnMut(&mut File, [u8; 4], u64, u64) -> Option<Option<T>>,
) -> Option<T> {
    for _ in 0..10_000 {
        if pos + 8 > end {
            return None;
        }
        let h = read_at(file, pos, 8)?;
        if h.len() < 8 {
            return None;
        }
        let id: [u8; 4] = h[..4].try_into().ok()?;
        let raw: [u8; 4] = h[4..8].try_into().ok()?;
        let size = u64::from(if big_endian {
            u32::from_be_bytes(raw)
        } else {
            u32::from_le_bytes(raw)
        });
        if let Some(found) = visit(file, id, pos + 8, size)? {
            return Some(found);
        }
        pos = pos + 8 + size + (size & 1);
    }
    None
}

/// `data` bytes / `fmt ` block size / rate, for PCM-like WAV.
fn wav_duration(file: &mut File) -> Option<f64> {
    let h = read_at(file, 0, 12)?;
    // RF64/BW64 keep the real sizes in `ds64`: unknown here.
    if h.len() < 12 || &h[..4] != b"RIFF" || &h[8..12] != b"WAVE" {
        return None;
    }
    let len = file.metadata().ok()?.len();
    let mut fmt: Option<(u32, u16)> = None; // rate, block align
    walk_chunks(file, 12, len, false, |file, id, body, size| {
        match &id {
            b"fmt " => {
                let f = read_at(file, body, 16)?;
                let tag = u16::from_le_bytes(f.get(0..2)?.try_into().ok()?);
                if !matches!(tag, 1 | 3 | 6 | 7 | 0xfffe) {
                    return None; // a codec, not samples: unknown
                }
                let rate = u32::from_le_bytes(f.get(4..8)?.try_into().ok()?);
                let align = u16::from_le_bytes(f.get(12..14)?.try_into().ok()?);
                fmt = Some((rate, align));
                Some(None)
            }
            b"data" => {
                let (rate, align) = fmt?;
                if size == 0 || size == u64::from(u32::MAX) || rate == 0 || align == 0 {
                    return None; // streaming size: unknown
                }
                Some(Some((size / u64::from(align)) as f64 / f64::from(rate)))
            }
            _ => Some(None),
        }
    })
}

/// `COMM` sample frames / rate (an 80-bit float).
fn aiff_duration(file: &mut File) -> Option<f64> {
    let h = read_at(file, 0, 12)?;
    if h.len() < 12 || &h[..4] != b"FORM" || !(&h[8..12] == b"AIFF" || &h[8..12] == b"AIFC") {
        return None;
    }
    let len = file.metadata().ok()?.len();
    walk_chunks(file, 12, len, true, |file, id, body, _| {
        if &id != b"COMM" {
            return Some(None);
        }
        let c = read_at(file, body, 18)?;
        let frames = u32::from_be_bytes(c.get(2..6)?.try_into().ok()?);
        let rate = extended_to_f64(c.get(8..18)?.try_into().ok()?);
        Some((frames > 0 && rate > 0.0).then(|| f64::from(frames) / rate))
    })
}

/// An IEEE 754 80-bit extended float (big-endian), as AIFF stores rates.
fn extended_to_f64(b: [u8; 10]) -> f64 {
    let exponent = (i32::from(b[0] & 0x7f) << 8) | i32::from(b[1]);
    let mantissa = u64::from_be_bytes(b[2..10].try_into().unwrap_or_default());
    if mantissa == 0 {
        return 0.0;
    }
    let value = mantissa as f64 * 2f64.powi(exponent - 16383 - 63);
    if b[0] & 0x80 != 0 { -value } else { value }
}

/// `moov/mvhd` duration / timescale.
fn mp4_duration(file: &mut File) -> Option<f64> {
    let len = file.metadata().ok()?.len();
    let (moov, moov_end) = find_box(file, 0, len, b"moov")?;
    let (mvhd, _) = find_box(file, moov, moov_end, b"mvhd")?;
    let m = read_at(file, mvhd, 32)?;
    let (scale, duration) = match *m.first()? {
        0 => (
            u32::from_be_bytes(m.get(12..16)?.try_into().ok()?),
            u64::from(u32::from_be_bytes(m.get(16..20)?.try_into().ok()?)),
        ),
        1 => (
            u32::from_be_bytes(m.get(20..24)?.try_into().ok()?),
            u64::from_be_bytes(m.get(24..32)?.try_into().ok()?),
        ),
        _ => return None,
    };
    if scale == 0 || duration == 0 || duration == u64::from(u32::MAX) || duration == u64::MAX {
        return None;
    }
    Some(duration as f64 / f64::from(scale))
}

/// The body start and end of the first `kind` box between `pos` and `end`.
fn find_box(file: &mut File, mut pos: u64, end: u64, kind: &[u8; 4]) -> Option<(u64, u64)> {
    for _ in 0..10_000 {
        let h = read_at(file, pos, 16)?;
        if h.len() < 8 || pos + 8 > end {
            return None;
        }
        let size32 = u32::from_be_bytes(h[..4].try_into().ok()?);
        let (header, size) = match size32 {
            0 => (8, end - pos),
            1 => (16, u64::from_be_bytes(h.get(8..16)?.try_into().ok()?)),
            n => (8, u64::from(n)),
        };
        if size < header || pos + size > end {
            return None;
        }
        if &h[4..8] == kind {
            return Some((pos + header, pos + size));
        }
        pos += size;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flac_streaminfo_is_read() {
        let mut f = b"fLaC".to_vec();
        f.extend([0x80, 0, 0, 34]); // last block, STREAMINFO, 34 bytes
        let mut si = [0u8; 34];
        // 48 000 Hz = 0x0BB80 in 20 bits; 960 000 samples = 20 s.
        si[10] = 0x0b;
        si[11] = 0xb8;
        si[12] = 0x00;
        si[13] = 0x00;
        si[14..18].copy_from_slice(&960_000u32.to_be_bytes());
        f.extend(si);
        assert_eq!(flac_streaminfo(&f), Some(20.0));
        si[14..18].copy_from_slice(&[0; 4]);
        let mut unknown = f[..8].to_vec();
        unknown.extend(si);
        assert_eq!(flac_streaminfo(&unknown), None, "0 samples = unknown");
    }

    #[test]
    fn xing_frame_count_is_read() {
        // MPEG-1 Layer III, 128 kbit/s, 44.1 kHz, stereo.
        let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
        frame.extend([0u8; 32]);
        frame.extend(b"Info");
        frame.extend(1u32.to_be_bytes());
        frame.extend(766u32.to_be_bytes());
        let d = xing_duration(&frame).unwrap();
        assert!((d - 766.0 * 1152.0 / 44_100.0).abs() < 1e-9);
        // Without the frame-count flag: unknown.
        let at = 4 + 32 + 4;
        frame[at..at + 4].copy_from_slice(&0u32.to_be_bytes());
        assert_eq!(xing_duration(&frame), None);
        // No Xing at all: unknown.
        assert_eq!(xing_duration(&[0xff, 0xfb, 0x90, 0x00, 0, 0]), None);
        assert!(mp3_header(&[0xff, 0xfb, 0xf0, 0]).is_none(), "bad bitrate");
    }

    #[test]
    fn extended_floats() {
        // 44 100 Hz and 48 000 Hz as AIFF writes them.
        let r44 = [0x40, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0];
        let r48 = [0x40, 0x0e, 0xbb, 0x80, 0, 0, 0, 0, 0, 0];
        assert_eq!(extended_to_f64(r44), 44_100.0);
        assert_eq!(extended_to_f64(r48), 48_000.0);
        assert_eq!(extended_to_f64([0; 10]), 0.0);
    }
}
