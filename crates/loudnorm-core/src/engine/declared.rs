//! How long a file says its audio is, from its own headers (P6 review).
//!
//! Overwrite-original tolerates decoder errors only when they come from
//! data appended after the audio ([`super::Measurement::decode_errors_tail_only`]).
//! That needs a length the junk cannot change:
//!
//! - **MP3:** the Xing/Info header's frame count. FFmpeg's own duration is
//!   no use here: when the file is much larger than the Xing header says
//!   (2 MB of zeros appended), it falls back to estimating from the bitrate
//!   and the file size (103 s for a 20 s file). No Xing header → unknown.
//! - **FLAC:** STREAMINFO's total sample count (0 means unknown).
//! - **Anything else:** the duration ffprobe reads from the container
//!   (WAV/AIFF chunk sizes, the MP4 `moov`, the last Ogg page), passed in.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// The declared audio length of `path` in seconds, or `None` if the file
/// does not declare one reliably. `probe` is ffprobe's view of it: its
/// container name picks the parser, and its duration is used for formats
/// other than MP3 and FLAC.
pub fn declared_duration(path: &Path, probe: &super::Probe) -> Option<f64> {
    let format = probe.format_name.split(',').next().unwrap_or_default();
    if format != "mp3" && format != "flac" {
        return probe.duration.filter(|d| d.is_finite() && *d > 0.0);
    }
    let mut file = File::open(path).ok()?;
    let skip = id3v2_size(&mut file).ok()?;
    file.seek(SeekFrom::Start(skip)).ok()?;
    let mut head = Vec::with_capacity(64 * 1024);
    file.take(64 * 1024).read_to_end(&mut head).ok()?;
    if format == "flac" {
        return head.starts_with(b"fLaC").then(|| flac_streaminfo(&head))?;
    }
    let at = first_mp3_frame(&head)?;
    xing_duration(&head[at..])
}

/// The size of an ID3v2 tag at the start of the file (0 if none).
fn id3v2_size(file: &mut File) -> io::Result<u64> {
    let mut h = [0u8; 10];
    if file.read(&mut h)? < 10 || &h[..3] != b"ID3" {
        return Ok(0);
    }
    let size = h[6..10]
        .iter()
        .fold(0u64, |acc, &b| (acc << 7) | u64::from(b & 0x7f));
    let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
    Ok(10 + size + footer)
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
}
