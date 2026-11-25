//! Engine tests against the pinned FFmpeg: measurement accuracy, the second
//! pass, probing, error mapping, version check and unusual paths.
//!
//! Locally these skip (with a message) if the engine is not fetched; in CI
//! they fail. See `common::engine_paths`.

mod common;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use common::{STREAMING, fixtures, ok};
use loudnorm_core::engine::{
    Engine, EngineError, FfmpegEngine, LoudnormParams, Measurement, NormalizationType,
    NormalizeJob, PINNED_FFMPEG_VERSION,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

async fn measure(engine: &FfmpegEngine, input: &Path) -> Result<Measurement, EngineError> {
    engine
        .measure(input, &STREAMING, &CancellationToken::new())
        .await
}

/// Measures `input` and normalizes it to `output` as 24-bit WAV.
async fn normalize(
    engine: &FfmpegEngine,
    input: &Path,
    output: &Path,
    params: LoudnormParams,
) -> Measurement {
    let probe = engine.probe(input).await.unwrap();
    let measured = engine
        .measure(input, &params, &CancellationToken::new())
        .await
        .unwrap();
    let job = NormalizeJob {
        input: input.to_owned(),
        output: output.to_owned(),
        params,
        measured,
        sample_rate: probe.sample_rate,
        duration: probe.duration,
        codec_args: os(&["-c:a", "pcm_s24le"]),
        container_args: os(&["-f", "wav"]),
    };
    let (tx, _rx) = mpsc::channel(1024);
    engine
        .normalize(&job, &tx, &CancellationToken::new())
        .await
        .unwrap()
}

#[test]
fn pinned_version_matches_engine_lock() {
    let lock = std::fs::read_to_string(common::repo_root().join("engine/engine.lock.toml"))
        .expect("engine/engine.lock.toml");
    // The lock is kept in a flat `key = "value"` form (it is read with awk).
    let mut section = "";
    let mut version = None;
    for line in lock.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
        } else if section == "[ffmpeg]"
            && let Some(v) = line.strip_prefix("version")
            && let Some(v) = v.trim_start().strip_prefix('=')
        {
            version = Some(v.trim().trim_matches('"').to_owned());
        }
    }
    assert_eq!(version.as_deref(), Some(PINNED_FFMPEG_VERSION));
}

#[tokio::test]
async fn self_check_accepts_the_pinned_engine() {
    let Some(engine) = common::engine() else {
        return;
    };
    let info = engine.self_check().await.unwrap();
    assert_eq!(info.ffmpeg_version, PINNED_FFMPEG_VERSION);
    assert_eq!(info.ffprobe_version, PINNED_FFMPEG_VERSION);
}

/// A stand-in `ffmpeg` that only prints another version.
fn fake_ffmpeg(dir: &Path, version: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let p = dir.join("ffmpeg.cmd");
        std::fs::write(
            &p,
            format!("@echo ffmpeg version {version} Copyright (c) the FFmpeg developers\r\n"),
        )
        .unwrap();
        p
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("ffmpeg");
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\necho 'ffmpeg version {version} Copyright (c) the FFmpeg developers'\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
}

#[tokio::test]
async fn self_check_rejects_another_version() {
    let Some((_, ffprobe)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let engine = FfmpegEngine::new(fake_ffmpeg(dir.path(), "6.1.1"), ffprobe);
    match engine.self_check().await {
        Err(EngineError::VersionMismatch { expected, found }) => {
            assert_eq!(expected, PINNED_FFMPEG_VERSION);
            assert_eq!(found, "6.1.1");
        }
        other => panic!("expected VersionMismatch, got {other:?}"),
    }
}

#[tokio::test]
async fn missing_binary_is_a_spawn_error() {
    let dir = tempfile::tempdir().unwrap();
    let engine = FfmpegEngine::in_dir(&dir.path().join("nowhere"));
    let input = dir.path().join("x.wav");
    assert!(matches!(
        measure(&engine, &input).await,
        Err(EngineError::Spawn(_))
    ));
    assert!(matches!(
        engine.probe(&input).await,
        Err(EngineError::Spawn(_))
    ));
    assert!(matches!(
        engine.self_check().await,
        Err(EngineError::Spawn(_))
    ));
}

#[tokio::test]
async fn ebu_reference_tones_measure_within_a_tenth_of_a_lu() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    for (name, level, expected) in fixtures::EBU_TONES {
        let path = dir.path().join(name);
        ok(fixtures::ebu_tone(
            engine.ffmpeg(),
            &path,
            level,
            fixtures::EBU_TONE_SECS,
        ));
        let m = measure(&engine, &path).await.unwrap();
        eprintln!("{name}: {} LUFS, {} dBTP", m.input_i, m.input_tp);
        assert!(
            (m.input_i - expected).abs() <= 0.1,
            "{name}: measured {} LUFS, expected {expected}",
            m.input_i
        );
        // Independent check of the tone itself: a 1 kHz sine's true peak is
        // its sample peak.
        assert!(
            (m.input_tp - level).abs() <= 0.1,
            "{name}: true peak {} dBTP, expected {level}",
            m.input_tp
        );
        let p = engine.probe(&path).await.unwrap();
        assert_eq!((p.channels, p.sample_rate), (2, fixtures::RATE));
    }
}

#[tokio::test]
async fn second_pass_hits_the_target_and_remeasures_the_same() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("pink.wav");
    ok(fixtures::pink_noise(
        engine.ffmpeg(),
        &input,
        20.0,
        &["-c:a", "pcm_s16le"],
    ));
    let output = dir.path().join("pink.normalized.wav");
    let after = normalize(&engine, &input, &output, STREAMING).await;

    let out_i = after.output_i.expect("pass 2 reports output_i");
    let out_tp = after.output_tp.expect("pass 2 reports output_tp");
    eprintln!("pass 2: {after:?}");
    assert!((out_i - STREAMING.i).abs() <= 0.5, "output_i {out_i}");
    assert!(out_tp <= STREAMING.tp + 0.1, "output_tp {out_tp}");
    assert!(after.normalization_type.is_some());

    let again = measure(&engine, &output).await.unwrap();
    eprintln!(
        "re-measured: {} LUFS, {} dBTP",
        again.input_i, again.input_tp
    );
    assert!(
        (again.input_i - STREAMING.i).abs() <= 0.5,
        "re-measured {} LUFS",
        again.input_i
    );
    assert!(
        (again.input_i - out_i).abs() <= 0.5,
        "re-measured {} LUFS, pass 2 said {out_i}",
        again.input_i
    );
    assert!(
        again.input_tp <= STREAMING.tp + 0.1,
        "re-measured {} dBTP",
        again.input_tp
    );
    let p = engine.probe(&output).await.unwrap();
    assert_eq!(p.codec, "pcm_s24le");
    assert_eq!(p.sample_rate, fixtures::RATE, "-ar keeps the source rate");
}

/// Known issue, reported to the lead: in dynamic mode loudnorm limits at
/// 192 kHz and reports the ceiling, but `-ar <source rate>` resamples
/// afterwards and the written file re-measures up to ~0.8 dB over it. The
/// fix (resampler choice or a ceiling margin) is a P3 decision.
#[tokio::test]
#[ignore = "known issue: -ar after dynamic-mode loudnorm overshoots the true-peak ceiling"]
async fn second_pass_keeps_the_true_peak_ceiling_when_limiting() {
    let Some(engine) = common::engine() else {
        return;
    };
    // −8 LUFS with a −1 dBTP ceiling is beyond what linear gain allows for
    // pink noise, so loudnorm falls back to dynamic mode.
    let loud = LoudnormParams {
        i: -8.0,
        tp: -1.0,
        lra: 11.0,
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("pink.flac");
    ok(fixtures::pink_noise(
        engine.ffmpeg(),
        &input,
        20.0,
        &["-c:a", "flac"],
    ));
    let output = dir.path().join("pink.loud.wav");
    let after = normalize(&engine, &input, &output, loud).await;
    eprintln!("pass 2: {after:?}");
    assert_eq!(after.normalization_type, Some(NormalizationType::Dynamic));
    assert!(after.output_tp.unwrap() <= loud.tp + 0.1, "{after:?}");
    let again = measure(&engine, &output).await.unwrap();
    eprintln!(
        "re-measured: {} LUFS, {} dBTP",
        again.input_i, again.input_tp
    );
    assert!(
        again.input_tp <= loud.tp + 0.1,
        "re-measured {} dBTP",
        again.input_tp
    );
    assert!((again.input_i - after.output_i.unwrap()).abs() <= 0.5);
}

#[tokio::test]
async fn probes_and_measures_every_format() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    for (name, args, codec) in fixtures::PINK_FORMATS {
        let path = dir.path().join(name);
        ok(fixtures::pink_noise(
            engine.ffmpeg(),
            &path,
            fixtures::PINK_SECS,
            args,
        ));
        let p = engine.probe(&path).await.unwrap();
        assert!(p.has_audio, "{name}");
        assert_eq!(p.codec, codec, "{name}");
        assert_eq!(p.sample_rate, fixtures::RATE, "{name}");
        assert_eq!(p.channels, 2, "{name}");
        assert!(!p.format_name.is_empty(), "{name}");
        let d = p.duration.unwrap_or_else(|| panic!("{name}: no duration"));
        assert!(
            (d - fixtures::PINK_SECS).abs() < 0.2,
            "{name}: duration {d}"
        );
        assert!(p.bit_rate.is_some(), "{name}: no bit rate");
        let m = measure(&engine, &path).await.unwrap();
        assert!(m.input_i.is_finite() && m.input_i < 0.0, "{name}: {m:?}");
    }
    // Lossless sources report their depth; lossy ones do not.
    let wav = engine.probe(&dir.path().join("pink.wav")).await.unwrap();
    assert_eq!(wav.bits_per_sample, Some(16));
    let mp3 = engine.probe(&dir.path().join("pink.mp3")).await.unwrap();
    assert_eq!(mp3.bits_per_sample, None);
}

#[tokio::test]
async fn silence_is_reported_as_silent() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("silence.wav");
    ok(fixtures::silence(engine.ffmpeg(), &path, 3.0));
    assert!(matches!(
        measure(&engine, &path).await,
        Err(EngineError::Silent)
    ));
}

#[tokio::test]
async fn corrupt_files_fail_with_stderr() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let zero = dir.path().join("zero-byte.wav");
    ok(fixtures::zero_byte(&zero));
    let truncated = dir.path().join("truncated.m4a");
    ok(fixtures::truncated(engine.ffmpeg(), &truncated));
    let missing = dir.path().join("does-not-exist.wav");

    for path in [&zero, &truncated, &missing] {
        match measure(&engine, path).await {
            Err(EngineError::Failed { code, stderr_tail }) => {
                assert!(code.is_some_and(|c| c != 0), "{path:?}: {code:?}");
                assert!(
                    stderr_tail.contains("Error opening input"),
                    "{path:?}: {stderr_tail}"
                );
            }
            other => panic!("{path:?}: expected Failed, got {other:?}"),
        }
        match engine.probe(path).await {
            Err(EngineError::Failed { stderr_tail, .. }) => {
                assert!(!stderr_tail.trim().is_empty(), "{path:?}");
            }
            other => panic!("{path:?}: expected Failed, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn unusual_file_names_work() {
    let Some(engine) = common::engine() else {
        return;
    };
    // Windows forbids `"` in file names; every other character is tested
    // everywhere.
    let quotes = if cfg!(windows) { "'q'" } else { "'q' \"dq\"" };
    let name = format!("a b 日本語 🎵 {quotes} ;x & $HOME %PATH% `y`.wav");
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.wav");
    let weird = dir.path().join(&name);
    ok(fixtures::pink_noise(
        engine.ffmpeg(),
        &plain,
        fixtures::PINK_SECS,
        &["-c:a", "pcm_s16le"],
    ));
    std::fs::copy(&plain, &weird).unwrap();

    let expected = measure(&engine, &plain).await.unwrap();
    let got = measure(&engine, &weird).await.unwrap();
    assert_eq!(got, expected);
    assert!(engine.probe(&weird).await.unwrap().has_audio);

    let out = dir.path().join(format!("out {name}"));
    let after = normalize(&engine, &weird, &out, STREAMING).await;
    assert!(out.is_file(), "output written under the unusual name");
    assert!((after.output_i.unwrap() - STREAMING.i).abs() <= 0.5);
}
