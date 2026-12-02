//! Choosing the output codec and container: "no lower quality than the
//! original" (handoff §4.2, build plan §4, D-06, D-25, D-33).
//!
//! [`plan`] is a pure function of the probe, the output-format setting and the
//! input's extension, so every rule here is unit-tested without the engine.
//!
//! - **Lossless inputs** (PCM in WAV or AIFF, FLAC, ALAC) keep the same codec,
//!   sample format and bit depth.
//! - **Lossy inputs** keep their codec at a bitrate no lower than the
//!   source's, rounded up to the encoder's next standard step (MP3 is CBR).
//!   An unknown source bitrate gets a high default.
//! - **Forced lossless** (D-06) is FLAC at the source's bit depth; float and
//!   lossy sources become 24-bit FLAC.
//! - The container is always named with an explicit `-f`.
//! - Stale `REPLAYGAIN_*` and `R128_*_GAIN` tags are blanked (D-33).

use std::ffi::OsString;

use crate::engine::Probe;
use crate::settings::OutputFormat;

/// How to encode one output.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodePlan {
    /// Encoder arguments, for example `-c:a libmp3lame -b:a 192k`.
    pub codec_args: Vec<OsString>,
    /// Muxer arguments (`-f <muxer>` plus muxer options), followed by the
    /// `-metadata` arguments that drop stale gain tags.
    pub container_args: Vec<OsString>,
    /// Output file extension without the dot. The input's own extension
    /// (case kept) when the container does not change.
    pub ext: String,
    /// `true` for lossy outputs, which are verified and corrected when risky
    /// (D-32, D-34).
    pub lossy: bool,
    /// Verify this lossy output even when its peak is far from the ceiling.
    /// Set for Vorbis: libvorbis re-encodes at 192 kbit/s and up lose about
    /// 0.5 LU on full-band material (P3 measured −0.53 LU on pink noise),
    /// a loudness bias D-34's peak window does not catch.
    pub always_verify: bool,
    /// The encoder bitrate in bit/s for lossy outputs.
    pub bit_rate: Option<u64>,
    /// Output bit depth for lossless outputs (for the size estimate).
    pub bits: Option<u32>,
}

/// The lossy codecs we re-encode, by ffprobe codec name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lossy {
    Mp3,
    Aac,
    Vorbis,
    Opus,
    Wma,
}

impl Lossy {
    fn from_codec(codec: &str) -> Option<Self> {
        Some(match codec {
            "mp3" => Self::Mp3,
            "aac" => Self::Aac,
            "vorbis" => Self::Vorbis,
            "opus" => Self::Opus,
            "wmav1" | "wmav2" => Self::Wma,
            _ => return None,
        })
    }

    fn encoder(self) -> &'static str {
        match self {
            Self::Mp3 => "libmp3lame",
            Self::Aac => "aac",
            Self::Vorbis => "libvorbis",
            Self::Opus => "libopus",
            Self::Wma => "wmav2",
        }
    }

    /// Used when the source bitrate is unknown (brief P3 §5).
    fn default_kbps(self) -> u32 {
        match self {
            Self::Mp3 => 320,
            Self::Aac | Self::Vorbis => 256,
            Self::Opus | Self::Wma => 192,
        }
    }

    /// The lowest bitrate we re-encode at, kbit/s: 96 per channel (80 for
    /// WMA), at most 192 (160 for WMA).
    ///
    /// Re-encoding a lossy file at its own bitrate adds a second generation
    /// of coding noise, so the copy is lower quality than the original even
    /// at "the same" bitrate. On peaky material that noise also moves the
    /// true peak by up to ±2 dB from encode to encode (P3 measured this on
    /// 128 kbit/s MP3 and 96 kbit/s Opus), which no single gain correction
    /// can follow (D-32). From these floors up, the same material stays
    /// within ±0.3 LU and under the ceiling, usually with no correction.
    fn floor_kbps(self, channels: u32) -> u32 {
        let ch = channels.max(1);
        match self {
            Self::Wma => (80 * ch).min(160),
            _ => (96 * ch).min(192),
        }
    }

    /// The encoder's standard steps in kbit/s, ascending, limited to what it
    /// accepts for this sample rate and channel count.
    fn steps(self, sample_rate: u32, channels: u32) -> Vec<u32> {
        let ch = channels.max(1);
        match self {
            // MPEG-1 layer III (32 kHz and up), MPEG-2 (16–24 kHz, at most
            // 160 kbit/s) and MPEG-2.5 (8–12 kHz, LAME writes at most 64).
            Self::Mp3 if sample_rate >= 32_000 || sample_rate == 0 => vec![
                32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ],
            Self::Mp3 if sample_rate >= 16_000 => {
                vec![8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
            }
            Self::Mp3 => vec![8, 16, 24, 32, 40, 48, 56, 64],
            Self::Aac => {
                // FFmpeg's AAC encoder caps at 6144 bits per channel per
                // 1024-sample frame.
                let rate = if sample_rate == 0 {
                    44_100
                } else {
                    sample_rate
                };
                let max = u64::from(6144 * ch) * u64::from(rate) / 1024 / 1000;
                keep_up_to(
                    &[
                        32, 48, 64, 96, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768,
                    ],
                    max,
                )
            }
            Self::Vorbis => keep_up_to(
                &[
                    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 400, 500, 640,
                    750, 1000,
                ],
                u64::from(vorbis_max_kbps(sample_rate, ch)),
            ),
            // libopus: at most 256 kbit/s per channel, 510 for stereo.
            Self::Opus => keep_up_to(
                &[
                    32, 48, 64, 96, 128, 160, 192, 256, 320, 384, 450, 510, 640, 768, 1024,
                ],
                u64::from(256 * ch).min(if ch <= 2 { 510 } else { u64::MAX }),
            ),
            Self::Wma => vec![32, 48, 64, 80, 96, 128, 160, 192, 256, 320],
        }
    }

    /// Headroom over the source bitrate before rounding up, percent.
    /// FFmpeg's AAC and libvorbis are average-bitrate encoders that land up
    /// to about 1 % under their target, and an Ogg source's bitrate
    /// includes container overhead; without headroom a source sitting
    /// exactly on a step would come out a little under it. MP3 and WMA are
    /// CBR and need none; Opus is encoded hard-CBR (see [`Lossy::extra_args`]).
    fn headroom_percent(self) -> u64 {
        match self {
            Self::Mp3 | Self::Wma => 0,
            Self::Aac | Self::Vorbis | Self::Opus => 2,
        }
    }

    /// Encoder options beyond codec and bitrate. libopus defaults to VBR,
    /// which on easy material spends far fewer bits than asked (P3 measured
    /// 64 kbit/s for a 96 kbit/s target), so it would come out below the
    /// source: hard CBR keeps "no lower bitrate" (§4.2).
    fn extra_args(self) -> &'static [&'static str] {
        match self {
            Self::Opus => &["-vbr", "off"],
            _ => &[],
        }
    }

    /// The bitrate to encode at, kbit/s. Never above what the encoder
    /// accepts at this sample rate and channel count: the source was encoded
    /// within the same limits, so the cap still keeps "no lower than the
    /// source".
    fn kbps(self, probe: &Probe) -> u32 {
        let steps = self.steps(probe.sample_rate, probe.channels);
        let top = *steps.last().expect("every codec has steps");
        let wanted = self.wanted_kbps(probe);
        steps.into_iter().find(|&s| s >= wanted).unwrap_or(top)
    }

    /// The source bitrate plus headroom (or the default), at least the
    /// floor, before rounding up to a step, kbit/s.
    fn wanted_kbps(self, probe: &Probe) -> u32 {
        let wanted = match probe.bit_rate {
            // Above 10 Mbit/s is no real lossy stream: libvorbis in quality
            // mode, for one, reports 4294967294.
            Some(bps) if bps > 0 && bps <= 10_000_000 => {
                let with_headroom = bps.saturating_mul(100 + self.headroom_percent()) / 100;
                u32::try_from(with_headroom.div_ceil(1000)).unwrap_or(u32::MAX)
            }
            _ => self.default_kbps(),
        };
        wanted.max(self.floor_kbps(probe.channels))
    }
}

/// The highest bitrate libvorbis accepts in bitrate mode, kbit/s, measured
/// with the pinned engine for 8–48 kHz, mono and stereo. Rates in between
/// take the lower neighbour; more channels scale the stereo value.
fn vorbis_max_kbps(sample_rate: u32, channels: u32) -> u32 {
    let (mono, stereo) = match sample_rate {
        1..11_025 => (40, 80),
        11_025..16_000 => (48, 96),
        16_000 => (96, 192),
        16_001..32_000 => (80, 160),
        32_000..44_100 => (160, 320),
        // 0 means unknown: assume a common rate.
        _ => (224, 500),
    };
    match channels {
        0 | 1 => mono,
        2 => stereo,
        n => stereo * n / 2,
    }
}

/// libvorbis has no bitrate mode above 50 kHz ("encoder setup failed" for
/// every bitrate); quality mode is used there.
const VORBIS_MAX_BITRATE_MODE_RATE: u32 = 50_000;

/// Above this many kbit/s a Vorbis source is encoded with `-q:a 10`.
///
/// FFmpeg runs libvorbis's bitrate mode "by estimate": `-b:a N` picks the
/// quality whose *nominal* rate is N, and the real rate depends on the
/// material. A quality-10 source (nominal 500k at 44.1/48 kHz stereo, really
/// 360–394k for noise) re-encoded at `-b:a 400k` (quality ≈ 9.5) came out at
/// 297–315k, well under the source. Quality 9's nominal rate is 64 % of the
/// bitrate-mode maximum (320 of 500); a source above it is quality 9.x or 10,
/// so it gets the encoder's best, quality 10, which equals `-b:a` at the
/// maximum (measured: 393 702 vs 393 762 bit/s) and is never lower quality
/// than the source (§4.2).
fn vorbis_quality_mode_above_kbps(sample_rate: u32, channels: u32) -> u32 {
    vorbis_max_kbps(sample_rate, channels) * 16 / 25
}

/// `steps` up to `max`, keeping at least the smallest step.
fn keep_up_to(steps: &[u32], max: u64) -> Vec<u32> {
    let mut kept: Vec<u32> = steps
        .iter()
        .copied()
        .filter(|&s| u64::from(s) <= max)
        .collect();
    if kept.is_empty() {
        kept.push(steps[0]);
    }
    kept
}

/// The container family ffprobe reports (its `format_name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Container {
    Wav,
    Aiff,
    Flac,
    Mp3,
    Mp4,
    Adts,
    Ogg,
    Asf,
    Other,
}

impl Container {
    fn from_probe(format_name: &str) -> Self {
        let first = format_name.split(',').next().unwrap_or("");
        match first {
            "wav" | "w64" => Self::Wav,
            "aiff" => Self::Aiff,
            "flac" => Self::Flac,
            "mp3" => Self::Mp3,
            "mov" | "mp4" | "m4a" | "ipod" => Self::Mp4,
            "aac" => Self::Adts,
            "ogg" | "opus" => Self::Ogg,
            "asf" => Self::Asf,
            _ => Self::Other,
        }
    }
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// PCM codecs the WAV muxer can write.
fn wav_can_hold(codec: &str) -> bool {
    codec.ends_with("le") || matches!(codec, "pcm_u8" | "pcm_alaw" | "pcm_mulaw")
}

/// FLAC sample format, `-bits_per_raw_sample` and extra flags for a depth.
/// FFmpeg's FLAC encoder writes 16 or 24 bits normally and 32 bits only as
/// "experimental"; other depths round up.
fn flac_args(bits: u32) -> (Vec<OsString>, u32) {
    let (fmt, bits) = match bits {
        0..=16 => ("s16", 16),
        17..=24 => ("s32", 24),
        _ => ("s32", 32),
    };
    let mut args = os(&["-c:a", "flac", "-sample_fmt", fmt]);
    args.extend(os(&["-bits_per_raw_sample", &bits.to_string()]));
    if bits == 32 {
        args.extend(os(&["-strict", "experimental"]));
    }
    (args, bits)
}

/// The source's bit depth for FLAC output: integer PCM and FLAC/ALAC keep
/// theirs; float, companded (A-law/μ-law, 16-bit when decoded) and lossy
/// sources follow D-06.
fn lossless_depth(probe: &Probe) -> u32 {
    let codec = probe.codec.as_str();
    if codec.starts_with("pcm_f") {
        return 24;
    }
    if matches!(codec, "pcm_alaw" | "pcm_mulaw") {
        return 16;
    }
    let lossless = codec.starts_with("pcm_") || matches!(codec, "flac" | "alac");
    match probe.bits_per_sample {
        Some(b) if lossless && b > 0 => b,
        _ => 24,
    }
}

/// Plans the encoding of one output. `input_ext` is the input file's
/// extension without the dot (kept, case and all, when the container stays).
pub fn plan(probe: &Probe, format: OutputFormat, input_ext: &str) -> EncodePlan {
    let mut p = match format {
        OutputFormat::Lossless if !is_flac_in_flac(probe) => forced_flac(probe),
        _ => same_as_input(probe, input_ext),
    };
    p.container_args.extend(strip_gain_tags(probe));
    p
}

fn is_flac_in_flac(probe: &Probe) -> bool {
    probe.codec == "flac" && Container::from_probe(&probe.format_name) == Container::Flac
}

fn forced_flac(probe: &Probe) -> EncodePlan {
    let (codec_args, bits) = flac_args(lossless_depth(probe));
    EncodePlan {
        codec_args,
        container_args: os(&["-f", "flac"]),
        ext: "flac".into(),
        lossy: false,
        always_verify: false,
        bit_rate: None,
        bits: Some(bits),
    }
}

fn same_as_input(probe: &Probe, input_ext: &str) -> EncodePlan {
    let container = Container::from_probe(&probe.format_name);
    let codec = probe.codec.as_str();
    let keep = |c: Container| -> String {
        if container == c {
            input_ext.to_owned()
        } else {
            default_ext(c).to_owned()
        }
    };

    if let Some(lossy) = Lossy::from_codec(codec) {
        let quality_mode = lossy == Lossy::Vorbis
            && (probe.sample_rate > VORBIS_MAX_BITRATE_MODE_RATE
                || lossy.wanted_kbps(probe)
                    > vorbis_quality_mode_above_kbps(probe.sample_rate, probe.channels));
        let kbps = lossy.kbps(probe);
        let mut codec_args = if quality_mode {
            // The highest quality: no lower than any source.
            os(&["-c:a", lossy.encoder(), "-q:a", "10"])
        } else {
            os(&["-c:a", lossy.encoder(), "-b:a", &format!("{kbps}k")])
        };
        codec_args.extend(os(lossy.extra_args()));
        let (muxer, ext) = match lossy {
            Lossy::Mp3 => ("mp3", keep(Container::Mp3)),
            Lossy::Aac if container == Container::Adts => ("adts", input_ext.to_owned()),
            Lossy::Aac => ("ipod", keep(Container::Mp4)),
            Lossy::Vorbis => ("ogg", keep(Container::Ogg)),
            Lossy::Opus => {
                let ext = keep(Container::Ogg);
                let ext = if container == Container::Ogg {
                    ext
                } else {
                    "opus".into()
                };
                let muxer = if ext.eq_ignore_ascii_case("opus") {
                    "opus"
                } else {
                    "ogg"
                };
                (muxer, ext)
            }
            Lossy::Wma => ("asf", keep(Container::Asf)),
        };
        return EncodePlan {
            codec_args,
            container_args: os(&["-f", muxer]),
            ext,
            lossy: true,
            always_verify: lossy == Lossy::Vorbis,
            bit_rate: (!quality_mode).then(|| u64::from(kbps) * 1000),
            bits: None,
        };
    }

    if codec.starts_with("pcm_") {
        let bits = probe.bits_per_sample;
        // Same codec, so the same sample format and depth (D-25).
        let codec_args = os(&["-c:a", codec]);
        let (container_args, ext) = match container {
            Container::Aiff => (os(&["-f", "aiff"]), input_ext.to_owned()),
            Container::Wav if wav_can_hold(codec) => {
                (os(&["-f", "wav", "-rf64", "auto"]), input_ext.to_owned())
            }
            _ if wav_can_hold(codec) => (os(&["-f", "wav", "-rf64", "auto"]), "wav".into()),
            _ => (os(&["-f", "aiff"]), "aiff".into()),
        };
        return EncodePlan {
            codec_args,
            container_args,
            ext,
            lossy: false,
            always_verify: false,
            bit_rate: None,
            bits,
        };
    }

    match codec {
        "flac" => {
            let (codec_args, bits) = flac_args(lossless_depth(probe));
            let (muxer, ext) = if container == Container::Ogg {
                ("ogg", input_ext.to_owned())
            } else {
                ("flac", keep(Container::Flac))
            };
            EncodePlan {
                codec_args,
                container_args: os(&["-f", muxer]),
                ext,
                lossy: false,
                always_verify: false,
                bit_rate: None,
                bits: Some(bits),
            }
        }
        "alac" => {
            let (fmt, bits) = match lossless_depth(probe) {
                0..=16 => ("s16p", 16),
                17..=24 => ("s32p", 24),
                _ => ("s32p", 32),
            };
            let mut codec_args = os(&["-c:a", "alac", "-sample_fmt", fmt]);
            codec_args.extend(os(&["-bits_per_raw_sample", &bits.to_string()]));
            EncodePlan {
                codec_args,
                container_args: os(&["-f", "ipod"]),
                ext: keep(Container::Mp4),
                lossy: false,
                always_verify: false,
                bit_rate: None,
                bits: Some(bits),
            }
        }
        // A codec we cannot write back: never lower quality, so FLAC.
        _ => forced_flac(probe),
    }
}

fn default_ext(c: Container) -> &'static str {
    match c {
        Container::Wav => "wav",
        Container::Aiff => "aiff",
        Container::Flac => "flac",
        Container::Mp3 => "mp3",
        Container::Mp4 => "m4a",
        Container::Adts => "aac",
        Container::Ogg => "ogg",
        Container::Asf => "wma",
        Container::Other => "flac",
    }
}

/// `true` for tags that carry a loudness correction for the original:
/// `REPLAYGAIN_*` and `R128_*_GAIN` (D-33). Case-insensitive, as FFmpeg's
/// metadata keys are.
pub fn is_gain_tag(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    k.starts_with("REPLAYGAIN_") || (k.starts_with("R128_") && k.ends_with("_GAIN"))
}

/// `-metadata KEY=` (container) and `-metadata:s:a:0 KEY=` (stream) for each
/// stale gain tag the probe found. FFmpeg drops a key set to an empty value.
pub fn strip_gain_tags(probe: &Probe) -> Vec<OsString> {
    let mut args = Vec::new();
    for (key, _) in probe.format_tags.iter().filter(|(k, _)| is_gain_tag(k)) {
        args.push("-metadata".into());
        args.push(format!("{key}=").into());
    }
    for (key, _) in probe.stream_tags.iter().filter(|(k, _)| is_gain_tag(k)) {
        args.push("-metadata:s:a:0".into());
        args.push(format!("{key}=").into());
    }
    args
}

/// Estimated output size in bytes, for the free-space check. `input_len` is
/// used when the duration is unknown, and bounds the estimate otherwise: a
/// bogus duration in a header (days, for a 5 MB file) must not demand
/// hundreds of GB. The bound is 64× the input when lossy becomes lossless
/// (a 32 kbit/s MP3 to 24-bit PCM is about 70×; such files are tiny) and 8×
/// otherwise (FLAC to WAV is about 2×, a low-bitrate source raised to the
/// lossy floor up to 6×).
pub fn estimate_bytes(probe: &Probe, plan: &EncodePlan, input_len: u64) -> u64 {
    let from_duration = estimate_from_duration(probe, plan, input_len);
    if input_len == 0 {
        return from_duration;
    }
    let source_lossy = Lossy::from_codec(&probe.codec).is_some();
    let factor = if source_lossy && !plan.lossy { 64 } else { 8 };
    from_duration.min(input_len.saturating_mul(factor))
}

fn estimate_from_duration(probe: &Probe, plan: &EncodePlan, input_len: u64) -> u64 {
    let Some(secs) = probe.duration.filter(|d| d.is_finite() && *d > 0.0) else {
        // Without a duration, assume the output is about as large as the
        // input, or ten times larger when lossy becomes lossless.
        let source_lossy = Lossy::from_codec(&probe.codec).is_some();
        return if source_lossy && !plan.lossy {
            input_len.saturating_mul(10)
        } else {
            input_len.saturating_add(input_len / 2)
        };
    };
    let bytes = if let Some(bps) = plan.bit_rate {
        bps as f64 / 8.0 * secs
    } else {
        let rate = f64::from(probe.sample_rate.max(1));
        let channels = f64::from(probe.channels.max(1));
        let pcm_bytes = pcm_bytes_per_sample(probe, plan);
        let pcm = rate * channels * pcm_bytes * secs;
        if plan.codec_args.iter().any(|a| a == "flac" || a == "alac") {
            pcm * 0.7
        } else {
            pcm
        }
    };
    bytes.ceil() as u64
}

fn pcm_bytes_per_sample(probe: &Probe, plan: &EncodePlan) -> f64 {
    let codec = probe.codec.as_str();
    let is_pcm_out = plan.codec_args.iter().any(|a| a == codec) && codec.starts_with("pcm_");
    if is_pcm_out {
        if matches!(codec, "pcm_u8" | "pcm_s8" | "pcm_alaw" | "pcm_mulaw") {
            return 1.0;
        }
        if codec.starts_with("pcm_f64") {
            return 8.0;
        }
    }
    let bits = plan.bits.unwrap_or(24);
    f64::from(bits.div_ceil(8).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(codec: &str, format: &str, bits: Option<u32>, bit_rate: Option<u64>) -> Probe {
        Probe {
            has_audio: true,
            codec: codec.into(),
            sample_rate: 44_100,
            channels: 2,
            sample_fmt: None,
            bits_per_sample: bits,
            bit_rate,
            duration: Some(60.0),
            format_name: format.into(),
            ..Probe::default()
        }
    }

    fn args(v: &[OsString]) -> Vec<String> {
        v.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    fn same(p: &Probe, ext: &str) -> EncodePlan {
        plan(p, OutputFormat::SameAsInput, ext)
    }

    #[test]
    fn mp3_rounds_up_to_the_next_cbr_step() {
        let cases = [
            (192_000, "192k"),
            (193_000, "224k"),
            (200_000, "224k"),
            (320_000, "320k"),
            (400_000, "320k"),
            // The stereo floor.
            (128_000, "192k"),
            (31_000, "192k"),
        ];
        for (src, want) in cases {
            let p = same(&probe("mp3", "mp3", None, Some(src)), "mp3");
            assert_eq!(args(&p.codec_args), ["-c:a", "libmp3lame", "-b:a", want]);
            assert_eq!(args(&p.container_args), ["-f", "mp3"]);
            assert!(p.lossy);
            assert_eq!(p.ext, "mp3");
        }
        // Unknown bitrate: 320k. MPEG-2 sample rates top out at 160k.
        let p = same(&probe("mp3", "mp3", None, None), "MP3");
        assert_eq!(args(&p.codec_args)[3], "320k");
        assert_eq!(p.ext, "MP3", "the input's extension is kept");
        let mut low = probe("mp3", "mp3", None, Some(150_000));
        low.sample_rate = 22_050;
        assert_eq!(args(&same(&low, "mp3").codec_args)[3], "160k");
        // Mono floor: 96k.
        let mut mono = probe("mp3", "mp3", None, Some(64_000));
        mono.channels = 1;
        assert_eq!(args(&same(&mono, "mp3").codec_args)[3], "96k");
        mono.bit_rate = Some(128_000);
        assert_eq!(args(&same(&mono, "mp3").codec_args)[3], "128k");
    }

    #[test]
    fn other_lossy_codecs() {
        let p = same(
            &probe("aac", "mov,mp4,m4a,3gp,3g2,mj2", None, Some(250_000)),
            "m4a",
        );
        assert_eq!(args(&p.codec_args), ["-c:a", "aac", "-b:a", "256k"]);
        // A source right on a step gets the next one (headroom).
        let p = same(&probe("aac", "mov,mp4,m4a", None, Some(191_500)), "m4a");
        assert_eq!(args(&p.codec_args)[3], "224k");
        let p = same(&probe("aac", "mov,mp4,m4a", None, Some(128_000)), "m4a");
        assert_eq!(args(&p.codec_args)[3], "192k", "floor");
        assert_eq!(args(&p.container_args), ["-f", "ipod"]);
        assert_eq!(p.ext, "m4a");
        let p = same(&probe("aac", "aac", None, None), "aac");
        assert_eq!(args(&p.codec_args)[3], "256k");
        assert_eq!(args(&p.container_args), ["-f", "adts"]);

        // A quality-10 source (P6): the encoder's best, not -b:a 400k.
        let q10 = same(&probe("vorbis", "ogg", None, Some(374_000)), "ogg");
        assert_eq!(args(&q10.codec_args), ["-c:a", "libvorbis", "-q:a", "10"]);
        // Up to quality 9's nominal rate (320k at 44.1 kHz stereo), bitrate
        // mode as before.
        let q9 = same(&probe("vorbis", "ogg", None, Some(313_000)), "ogg");
        assert_eq!(args(&q9.codec_args), ["-c:a", "libvorbis", "-b:a", "320k"]);
        let mut mono = probe("vorbis", "ogg", None, Some(150_000));
        mono.channels = 1;
        assert_eq!(
            args(&same(&mono, "ogg").codec_args)[3],
            "10",
            "mono: over 143k"
        );
        let p = same(&probe("vorbis", "ogg", None, Some(200_000)), "oga");
        assert_eq!(args(&p.codec_args), ["-c:a", "libvorbis", "-b:a", "224k"]);
        assert_eq!(args(&p.container_args), ["-f", "ogg"]);
        assert_eq!(p.ext, "oga");
        assert_eq!(
            args(&same(&probe("vorbis", "ogg", None, None), "ogg").codec_args)[3],
            "256k"
        );

        let p = same(&probe("opus", "ogg", None, Some(119_330)), "opus");
        assert_eq!(
            args(&p.codec_args),
            ["-c:a", "libopus", "-b:a", "192k", "-vbr", "off"]
        );
        let p = same(&probe("opus", "ogg", None, Some(250_000)), "opus");
        assert_eq!(args(&p.codec_args)[3], "256k");
        assert_eq!(args(&p.container_args), ["-f", "opus"]);
        let p = same(&probe("opus", "ogg", None, None), "ogg");
        assert_eq!(args(&p.codec_args)[3], "192k");
        assert_eq!(args(&p.container_args), ["-f", "ogg"]);
        // Mono Opus tops out at 256k.
        let mut mono = probe("opus", "ogg", None, Some(400_000));
        mono.channels = 1;
        assert_eq!(args(&same(&mono, "opus").codec_args)[3], "256k");

        for codec in ["wmav1", "wmav2"] {
            let p = same(&probe(codec, "asf", None, Some(128_000)), "wma");
            assert_eq!(args(&p.codec_args), ["-c:a", "wmav2", "-b:a", "160k"]);
            assert_eq!(args(&p.container_args), ["-f", "asf"]);
        }
        assert_eq!(
            args(&same(&probe("wmav2", "asf", None, None), "wma").codec_args)[3],
            "192k"
        );
    }

    #[test]
    fn lossy_bitrate_is_never_lower_than_the_source() {
        for codec in ["mp3", "aac", "vorbis", "opus", "wmav2"] {
            let l = Lossy::from_codec(codec).unwrap();
            for kbps in (8..=320).step_by(7) {
                let p = probe(codec, "x", None, Some(u64::from(kbps) * 1000));
                let got = l.kbps(&p);
                let top = *l.steps(44_100, 2).last().unwrap();
                assert!(got >= kbps || got == top, "{codec} {kbps} -> {got}");
            }
        }
    }

    #[test]
    fn lossless_keeps_codec_and_depth() {
        let p = same(&probe("pcm_s24le", "wav", Some(24), None), "wav");
        assert_eq!(args(&p.codec_args), ["-c:a", "pcm_s24le"]);
        assert_eq!(args(&p.container_args), ["-f", "wav", "-rf64", "auto"]);
        assert!(!p.lossy);
        let p = same(&probe("pcm_f32le", "wav", Some(32), None), "WAVE");
        assert_eq!(args(&p.codec_args), ["-c:a", "pcm_f32le"]);
        assert_eq!(p.ext, "WAVE");
        let p = same(&probe("pcm_s16be", "aiff", Some(16), None), "aif");
        assert_eq!(args(&p.codec_args), ["-c:a", "pcm_s16be"]);
        assert_eq!(args(&p.container_args), ["-f", "aiff"]);
        assert_eq!(p.ext, "aif");
        // PCM in another container goes to WAV, or AIFF for big-endian.
        let p = same(&probe("pcm_s16be", "mov,mp4", Some(16), None), "m4a");
        assert_eq!(args(&p.container_args), ["-f", "aiff"]);
        assert_eq!(p.ext, "aiff");

        let p = same(&probe("flac", "flac", Some(24), None), "flac");
        assert_eq!(
            args(&p.codec_args),
            [
                "-c:a",
                "flac",
                "-sample_fmt",
                "s32",
                "-bits_per_raw_sample",
                "24"
            ]
        );
        assert_eq!(args(&p.container_args), ["-f", "flac"]);
        let p = same(&probe("flac", "flac", Some(16), None), "flac");
        assert_eq!(args(&p.codec_args)[3], "s16");
        let p = same(&probe("flac", "ogg", Some(16), None), "oga");
        assert_eq!(args(&p.container_args), ["-f", "ogg"]);

        let p = same(&probe("alac", "mov,mp4,m4a", Some(24), None), "m4a");
        assert_eq!(
            args(&p.codec_args),
            [
                "-c:a",
                "alac",
                "-sample_fmt",
                "s32p",
                "-bits_per_raw_sample",
                "24"
            ]
        );
        assert_eq!(args(&p.container_args), ["-f", "ipod"]);
    }

    #[test]
    fn forced_lossless_is_flac() {
        let lossless = |p: &Probe| plan(p, OutputFormat::Lossless, "x");
        let depth = |p: &EncodePlan| args(&p.codec_args)[5].clone();
        let p = lossless(&probe("pcm_s16le", "wav", Some(16), None));
        assert_eq!(p.ext, "flac");
        assert_eq!(args(&p.container_args), ["-f", "flac"]);
        assert_eq!(depth(&p), "16");
        assert_eq!(
            depth(&lossless(&probe("pcm_s24le", "wav", Some(24), None))),
            "24"
        );
        assert_eq!(
            depth(&lossless(&probe("pcm_f32le", "wav", Some(32), None))),
            "24"
        );
        assert_eq!(
            depth(&lossless(&probe("alac", "mov", Some(16), None))),
            "16"
        );
        let p = lossless(&probe("pcm_s32le", "wav", Some(32), None));
        assert_eq!(depth(&p), "32");
        assert!(args(&p.codec_args).contains(&"experimental".to_owned()));
        for codec in ["mp3", "aac", "vorbis", "opus", "wmav2"] {
            let p = lossless(&probe(codec, "x", None, Some(128_000)));
            assert_eq!(depth(&p), "24", "{codec}");
            assert!(!p.lossy);
            assert_eq!(p.ext, "flac");
        }
        // FLAC stays FLAC, extension kept.
        let p = plan(
            &probe("flac", "flac", Some(16), None),
            OutputFormat::Lossless,
            "FLAC",
        );
        assert_eq!(p.ext, "FLAC");
    }

    #[test]
    fn stale_gain_tags_are_blanked() {
        let mut p = probe("mp3", "mp3", None, Some(128_000));
        p.format_tags = vec![
            ("title".into(), "T".into()),
            ("REPLAYGAIN_TRACK_GAIN".into(), "-3 dB".into()),
            ("replaygain_album_peak".into(), "0.9".into()),
        ];
        p.stream_tags = vec![
            ("R128_TRACK_GAIN".into(), "12".into()),
            ("R128_ALBUM_GAIN".into(), "12".into()),
            ("R128_OTHER".into(), "x".into()),
            ("artist".into(), "A".into()),
        ];
        let plan = same(&p, "mp3");
        assert_eq!(
            args(&plan.container_args),
            [
                "-f",
                "mp3",
                "-metadata",
                "REPLAYGAIN_TRACK_GAIN=",
                "-metadata",
                "replaygain_album_peak=",
                "-metadata:s:a:0",
                "R128_TRACK_GAIN=",
                "-metadata:s:a:0",
                "R128_ALBUM_GAIN=",
            ]
        );
    }

    #[test]
    fn size_estimates() {
        let mp3 = probe("mp3", "mp3", None, Some(256_000));
        let p = same(&mp3, "mp3");
        assert_eq!(estimate_bytes(&mp3, &p, 0), 256_000 / 8 * 60);
        let wav = probe("pcm_s24le", "wav", Some(24), None);
        let p = same(&wav, "wav");
        assert_eq!(estimate_bytes(&wav, &p, 0), 44_100 * 2 * 3 * 60);
        let p = plan(&wav, OutputFormat::Lossless, "wav");
        let flac = estimate_bytes(&wav, &p, 0);
        assert_eq!(flac, (44_100.0 * 2.0 * 3.0 * 60.0 * 0.7_f64).ceil() as u64);
        // A bogus 16-day duration in a 5 MB file is bounded by the file size.
        let mut bogus = wav.clone();
        bogus.duration = Some(16.0 * 86_400.0);
        let p = same(&bogus, "wav");
        assert_eq!(estimate_bytes(&bogus, &p, 5_000_000), 40_000_000);
        let mut unknown = mp3.clone();
        unknown.duration = None;
        assert_eq!(
            estimate_bytes(
                &unknown,
                &plan(&unknown, OutputFormat::Lossless, "mp3"),
                100
            ),
            1000
        );
    }
}
