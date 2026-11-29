//! Parsing `ffprobe -v error -print_format json -show_format -show_streams`.

use serde::Deserialize;
use serde_json::{Map, Value};

use super::Probe;

#[derive(Deserialize)]
struct Output {
    #[serde(default)]
    streams: Vec<Stream>,
    format: Option<Format>,
}

/// ffprobe prints most numbers as JSON strings and a few as numbers, so
/// every numeric field goes through [`Num`].
#[derive(Deserialize)]
struct Stream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    sample_rate: Option<Num>,
    channels: Option<Num>,
    sample_fmt: Option<String>,
    bits_per_sample: Option<Num>,
    bits_per_raw_sample: Option<Num>,
    bit_rate: Option<Num>,
    duration: Option<Num>,
    tags: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
struct Format {
    format_name: Option<String>,
    bit_rate: Option<Num>,
    duration: Option<Num>,
    tags: Option<Map<String, Value>>,
}

/// Tag values are strings in ffprobe's JSON; anything else is kept as its
/// JSON text.
fn tags(map: Option<&Map<String, Value>>) -> Vec<(String, String)> {
    map.into_iter()
        .flatten()
        .map(|(k, v)| {
            let v = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            (k.clone(), v)
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Num {
    Int(u64),
    Float(f64),
    Text(String),
}

impl Num {
    fn f64(&self) -> Option<f64> {
        let v = match self {
            Num::Int(i) => *i as f64,
            Num::Float(f) => *f,
            Num::Text(s) => s.trim().parse().ok()?,
        };
        v.is_finite().then_some(v)
    }

    fn u64(&self) -> Option<u64> {
        match self {
            Num::Int(i) => Some(*i),
            Num::Float(f) if f.is_finite() && *f >= 0.0 => Some(*f as u64),
            Num::Float(_) => None,
            Num::Text(s) => s.trim().parse().ok(),
        }
    }

    fn u32(&self) -> Option<u32> {
        self.u64().and_then(|v| u32::try_from(v).ok())
    }
}

/// Parses ffprobe's JSON. Uses the first audio stream; `None` if the text is
/// not ffprobe JSON at all.
pub(crate) fn parse(json: &str) -> Option<Probe> {
    let out: Output = serde_json::from_str(json).ok()?;
    let format = out.format.as_ref();
    let format_name = format
        .and_then(|f| f.format_name.clone())
        .unwrap_or_default();
    let format_bit_rate = format.and_then(|f| f.bit_rate.as_ref()).and_then(Num::u64);
    let format_duration = format.and_then(|f| f.duration.as_ref()).and_then(Num::f64);
    let format_tags = tags(format.and_then(|f| f.tags.as_ref()));

    let Some(s) = out
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"))
    else {
        return Some(Probe {
            has_audio: false,
            codec: String::new(),
            sample_rate: 0,
            channels: 0,
            sample_fmt: None,
            bits_per_sample: None,
            bit_rate: format_bit_rate,
            duration: format_duration,
            format_name,
            format_tags,
            stream_tags: Vec::new(),
        });
    };

    // `bits_per_raw_sample` is the source depth (24 for s24 in s32); it is
    // missing for PCM, where `bits_per_sample` is the depth. Lossy codecs
    // report 0 for both.
    let bits_per_sample = [&s.bits_per_raw_sample, &s.bits_per_sample]
        .into_iter()
        .filter_map(|n| n.as_ref().and_then(Num::u32))
        .find(|&b| b > 0);

    Some(Probe {
        has_audio: true,
        codec: s.codec_name.clone().unwrap_or_default(),
        sample_rate: s.sample_rate.as_ref().and_then(Num::u32).unwrap_or(0),
        channels: s.channels.as_ref().and_then(Num::u32).unwrap_or(0),
        sample_fmt: s.sample_fmt.clone(),
        bits_per_sample,
        bit_rate: s.bit_rate.as_ref().and_then(Num::u64).or(format_bit_rate),
        duration: s
            .duration
            .as_ref()
            .and_then(Num::f64)
            .filter(|d| *d > 0.0)
            .or(format_duration.filter(|d| *d > 0.0)),
        format_name,
        format_tags,
        stream_tags: tags(s.tags.as_ref()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_audio_stream_and_fallbacks() {
        let json = r#"{
          "streams": [
            { "index": 0, "codec_name": "mjpeg", "codec_type": "video" },
            { "index": 1, "codec_name": "flac", "codec_type": "audio",
              "sample_fmt": "s32", "sample_rate": "48000", "channels": 2,
              "bits_per_sample": 0, "bits_per_raw_sample": "24" },
            { "index": 2, "codec_name": "aac", "codec_type": "audio",
              "sample_rate": "44100", "channels": 1 }
          ],
          "format": { "format_name": "flac", "duration": "12.500000",
                      "bit_rate": "1411200" }
        }"#;
        let p = parse(json).unwrap();
        assert!(p.has_audio);
        assert_eq!(p.codec, "flac");
        assert_eq!(p.sample_rate, 48000);
        assert_eq!(p.channels, 2);
        assert_eq!(p.sample_fmt.as_deref(), Some("s32"));
        assert_eq!(p.bits_per_sample, Some(24));
        assert_eq!(p.bit_rate, Some(1_411_200));
        assert_eq!(p.duration, Some(12.5));
        assert_eq!(p.format_name, "flac");
    }

    #[test]
    fn lossy_and_pcm_depths() {
        let mp3 = r#"{"streams":[{"codec_type":"audio","codec_name":"mp3",
            "sample_rate":"44100","channels":2,"bits_per_sample":0,
            "bit_rate":"192000","duration":"5.0"}],"format":{"format_name":"mp3"}}"#;
        let p = parse(mp3).unwrap();
        assert_eq!(p.bits_per_sample, None);
        assert_eq!(p.bit_rate, Some(192_000));
        assert_eq!(p.duration, Some(5.0));

        let wav = r#"{"streams":[{"codec_type":"audio","codec_name":"pcm_s16le",
            "sample_rate":"8000","channels":1,"bits_per_sample":16}],
            "format":{"format_name":"wav","duration":"N/A"}}"#;
        let p = parse(wav).unwrap();
        assert_eq!(p.bits_per_sample, Some(16));
        assert_eq!(p.duration, None);
    }

    #[test]
    fn tags_from_format_and_first_audio_stream() {
        let json = r#"{"streams":[
            {"codec_type":"video","tags":{"comment":"cover"}},
            {"codec_type":"audio","codec_name":"vorbis",
             "tags":{"TITLE":"T","R128_TRACK_GAIN":"12"}}],
            "format":{"format_name":"ogg","tags":{"REPLAYGAIN_TRACK_GAIN":"-3 dB","n":5}}}"#;
        let mut p = parse(json).unwrap();
        // The order is serde_json's map order: sorted, or the file's order
        // when another crate in the build (GPUI, in the app) enables its
        // `preserve_order` feature. Nothing depends on it.
        p.stream_tags.sort();
        p.format_tags.sort();
        assert_eq!(
            p.stream_tags,
            [
                ("R128_TRACK_GAIN".to_owned(), "12".to_owned()),
                ("TITLE".to_owned(), "T".to_owned())
            ]
        );
        assert_eq!(
            p.format_tags,
            [
                ("REPLAYGAIN_TRACK_GAIN".to_owned(), "-3 dB".to_owned()),
                ("n".to_owned(), "5".to_owned())
            ]
        );
        let p = parse(r#"{"streams":[{"codec_type":"audio"}],"format":{}}"#).unwrap();
        assert!(p.format_tags.is_empty() && p.stream_tags.is_empty());
    }

    #[test]
    fn no_audio_and_garbage() {
        let p = parse(r#"{"streams":[],"format":{"format_name":"mov,mp4"}}"#).unwrap();
        assert!(!p.has_audio);
        assert_eq!(p.format_name, "mov,mp4");
        assert!(parse("{").is_none());
        assert!(parse("").is_none());
    }
}
