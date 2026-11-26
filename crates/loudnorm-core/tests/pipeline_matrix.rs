//! Every lossy codec at every common sample rate, mono and stereo: the
//! bitrate the pipeline picks must be one the encoder accepts (the review
//! found libvorbis refusing the 192 kbit/s floor at low rates), and the
//! output must keep the "no lower bitrate" rule (§4.2).

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use common::pipe;
use loudnorm_core::engine::Engine;
use loudnorm_core::pipeline::{FileOutcome, PipelineCtx};
use loudnorm_core::settings::Settings;

const RATES: [u32; 7] = [8000, 11025, 16000, 22050, 32000, 44100, 48000];

fn encode(ffmpeg: &Path, out: &Path, rate: u32, channels: u32, args: &[&str]) {
    let st = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!(
            "anoisesrc=color=pink:sample_rate={rate}:amplitude=0.3:seed=5:duration=2"
        ))
        .args(["-ac", &channels.to_string()])
        .args(args)
        .arg(out)
        .status()
        .unwrap();
    assert!(st.success(), "making {}", out.display());
}

#[tokio::test(flavor = "multi_thread")]
async fn every_lossy_codec_rate_and_channel_count_encodes() {
    let Some(engine) = common::engine() else {
        return;
    };
    let ffmpeg = engine.ffmpeg().to_owned();
    let engine = Arc::new(engine);
    let dir = tempfile::tempdir().unwrap();
    let ctx = PipelineCtx::without_journal();
    let mut cases: Vec<(String, u32, u32, Vec<&str>)> = Vec::new();
    for rate in RATES {
        for ch in [1u32, 2] {
            let vorbis_kbps = if ch == 1 { "32k" } else { "48k" };
            cases.push((
                "mp3".into(),
                rate,
                ch,
                vec!["-c:a", "libmp3lame", "-b:a", "32k"],
            ));
            cases.push(("m4a".into(), rate, ch, vec!["-c:a", "aac", "-b:a", "32k"]));
            cases.push((
                "ogg".into(),
                rate,
                ch,
                vec!["-c:a", "libvorbis", "-b:a", vorbis_kbps],
            ));
            cases.push(("wma".into(), rate, ch, vec!["-c:a", "wmav2", "-b:a", "32k"]));
            // libopus takes 8, 12, 16, 24 and 48 kHz.
            if [8000, 16000, 48000].contains(&rate) {
                cases.push((
                    "opus".into(),
                    rate,
                    ch,
                    vec!["-c:a", "libopus", "-b:a", "32k"],
                ));
            }
        }
    }
    // Vorbis above 50 kHz has no bitrate mode at all.
    cases.push((
        "ogg".into(),
        96_000,
        2,
        vec!["-c:a", "libvorbis", "-q:a", "3"],
    ));

    let mut problems = Vec::new();
    for (ext, rate, ch, args) in &cases {
        let input = dir.path().join(format!("in-{rate}-{ch}.{ext}"));
        encode(&ffmpeg, &input, *rate, *ch, args);
        let src = engine.probe(&input).await.unwrap();
        let (o, _) = pipe::run(engine.clone(), &ctx, &input, Settings::default()).await;
        let label = format!("{ext} {rate} Hz {ch} ch");
        let FileOutcome::Done { output, .. } = &o else {
            problems.push(format!("{label}: {o:?}"));
            continue;
        };
        let out = engine.probe(output).await.unwrap();
        assert_eq!(out.codec, src.codec, "{label}");
        assert_eq!(out.sample_rate, src.sample_rate, "{label}");
        assert_eq!(out.channels, src.channels, "{label}");
        match (src.bit_rate, out.bit_rate) {
            // libvorbis in quality mode reports a nonsense stream bitrate;
            // compare file sizes per second instead.
            _ if args.contains(&"-q:a") => {
                let (si, so) = (
                    std::fs::metadata(&input).unwrap().len(),
                    std::fs::metadata(output).unwrap().len(),
                );
                if so < si {
                    problems.push(format!("{label}: {so} bytes < source {si}"));
                }
            }
            (Some(s), Some(b)) if b < s => {
                problems.push(format!("{label}: bitrate {b} < source {s}"));
            }
            (Some(_), Some(_)) => {}
            other => problems.push(format!("{label}: bitrates {other:?}")),
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
    eprintln!("{} cases", cases.len());
}
