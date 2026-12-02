//! Engine tests against the pinned FFmpeg: measurement accuracy, the second
//! pass, probing, error mapping, version check and unusual paths.
//!
//! Locally these skip (with a message) if the engine is not fetched; in CI
//! they fail. See `common::engine_paths`.

mod common;

use std::ffi::OsString;
use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use common::{STREAMING, fixtures, ok};
use loudnorm_core::engine::{
    Engine, EngineError, FfmpegEngine, GainPlan, LoudnormParams, Measurement, NormalizationType,
    NormalizeJob, PINNED_FFMPEG_VERSION, PINNED_HASHES, PinnedHashes, plan_gain,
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

/// Measures `input`, plans the gain and normalizes it to `output` as 24-bit
/// WAV. Returns the plan and what `normalize` returned.
async fn normalize(
    engine: &FfmpegEngine,
    input: &Path,
    output: &Path,
    params: LoudnormParams,
) -> (GainPlan, Measurement) {
    let probe = engine.probe(input).await.unwrap();
    let measured = engine
        .measure(input, &params, &CancellationToken::new())
        .await
        .unwrap();
    let gain = plan_gain(&measured, &params);
    let job = NormalizeJob {
        input: input.to_owned(),
        output: output.to_owned(),
        measured,
        gain,
        duration: probe.duration,
        codec_args: os(&["-c:a", "pcm_s24le"]),
        container_args: os(&["-f", "wav"]),
    };
    let (tx, _rx) = mpsc::channel(1024);
    let after = engine
        .normalize(&job, &tx, &CancellationToken::new())
        .await
        .unwrap();
    (gain, after)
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
    assert!(info.checks.contains("test encode ok"), "{}", info.checks);
    eprintln!("launch check: {}", info.checks);
}

/// The launch check with the pinned hashes embedded at build time: the
/// fetched engine is byte-for-byte the pinned build.
#[tokio::test]
async fn self_check_verifies_the_pinned_hashes() {
    let Some(engine) = common::engine() else {
        return;
    };
    let Some(pinned) = PINNED_HASHES else {
        panic!("engine.lock.toml has hashes for every target CI builds");
    };
    // An engine taken from LOUDNORM_FFMPEG may be a signed copy (macOS
    // packages), which never matches; the fetched one always does.
    if std::env::var_os("LOUDNORM_FFMPEG").is_some() {
        return;
    }
    let info = engine
        .with_pinned_hashes(pinned)
        .self_check()
        .await
        .unwrap();
    assert!(info.checks.contains("SHA-256 matches"), "{}", info.checks);
}

/// A copy with one byte appended still runs, but is not the pinned build.
#[tokio::test]
async fn self_check_rejects_a_modified_binary() {
    let Some((ffmpeg, ffprobe)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let copy = dir
        .path()
        .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(&ffmpeg, &copy).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&copy)
        .unwrap()
        .write_all(b"\0")
        .unwrap();
    let pinned = PinnedHashes {
        target: "test",
        ffmpeg: "0000000000000000000000000000000000000000000000000000000000000000",
        ffprobe: "0000000000000000000000000000000000000000000000000000000000000000",
    };
    let engine = FfmpegEngine::new(&copy, &ffprobe).with_pinned_hashes(pinned);
    match engine.self_check().await {
        Err(EngineError::Damaged { path, problem }) => {
            assert_eq!(path, copy);
            assert!(problem.contains("SHA-256"), "{problem}");
        }
        other => panic!("expected Damaged, got {other:?}"),
    }
}

/// A garbage `ffmpeg` (here: shell commands without a `#!` line) is never
/// run, so it cannot leave a stray file in the working directory as the
/// ENOEXEC `/bin/sh` fallback did (P5 review). Applies to a `#!` script
/// too: the launch check wants a native executable.
#[tokio::test]
async fn self_check_rejects_files_that_are_no_program() {
    let Some((_, ffprobe)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let garbage = dir
        .path()
        .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&garbage, b"touch stray-file\necho ffmpeg version 9.1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&garbage, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let engine = FfmpegEngine::new(&garbage, &ffprobe);
    match engine.self_check().await {
        Err(EngineError::Damaged { problem, .. }) => {
            assert!(problem.contains("executable"), "{problem}");
        }
        other => panic!("expected Damaged, got {other:?}"),
    }
    // A normal engine call refuses it as well, before starting anything.
    let cancel = CancellationToken::new();
    let r = engine
        .measure(&dir.path().join("x.wav"), &STREAMING, &cancel)
        .await;
    assert!(matches!(r, Err(EngineError::Spawn(_))), "{r:?}");
    assert!(!dir.path().join("stray-file").exists());
    assert!(!std::env::current_dir().unwrap().join("stray-file").exists());

    let script = common::fake_program(
        dir.path(),
        "ffmpeg",
        &common::version_script("ffmpeg", PINNED_FFMPEG_VERSION),
    );
    let r = FfmpegEngine::new(script, &ffprobe).self_check().await;
    assert!(matches!(r, Err(EngineError::Damaged { .. })), "{r:?}");
}

/// A test encode that does not finish in time fails the launch check, and
/// its ffmpeg is stopped.
#[tokio::test]
async fn self_check_times_out_a_hanging_encode() {
    let Some(engine) = common::engine() else {
        return;
    };
    let engine = engine.with_self_test_timeout(Duration::from_millis(1));
    let t0 = std::time::Instant::now();
    match engine.self_check().await {
        Err(EngineError::Damaged { problem, .. }) => {
            assert!(problem.contains("within 1 ms"), "{problem}");
        }
        other => panic!("expected Damaged, got {other:?}"),
    }
    assert!(t0.elapsed() < Duration::from_secs(5));
}

/// A native program that never answers `-version` fails the launch check
/// within the limit, and is stopped. (Built from one line of C: every
/// standard tool rejects `-version` and exits.)
#[cfg(target_os = "linux")]
#[tokio::test]
async fn self_check_times_out_a_hanging_version() {
    use std::io::Write as _;
    let Some((_, ffprobe)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("ffmpeg");
    let cc = std::process::Command::new("cc")
        .args(["-x", "c", "-", "-o"])
        .arg(&fake)
        .stdin(std::process::Stdio::piped())
        .spawn();
    let Ok(mut cc) = cc else {
        eprintln!("SKIPPING: no C compiler to build the hanging stand-in");
        return;
    };
    cc.stdin
        .take()
        .unwrap()
        .write_all(b"#include <unistd.h>\nint main(void) { for (;;) pause(); }\n")
        .unwrap();
    assert!(cc.wait().unwrap().success());
    let engine =
        FfmpegEngine::new(&fake, ffprobe).with_self_test_timeout(Duration::from_millis(500));
    let t0 = std::time::Instant::now();
    match engine.self_check().await {
        Err(EngineError::Damaged { path, problem }) => {
            assert_eq!(path, fake);
            assert!(
                problem.contains("`-version` did not answer within 500 ms"),
                "{problem}"
            );
        }
        other => panic!("expected Damaged, got {other:?}"),
    }
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    let marker = fake.to_string_lossy().into_owned();
    assert!(common::procs::find_by_arg(&marker, Duration::ZERO).is_none());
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
        // Independent check of the tone itself: the true peak of a pure
        // sine equals its amplitude.
        assert!(
            (m.input_tp - level).abs() <= 0.1,
            "{name}: true peak {} dBTP, expected {level}",
            m.input_tp
        );
        let p = engine.probe(&path).await.unwrap();
        assert_eq!((p.channels, p.sample_rate), (2, fixtures::RATE));
    }
}

/// Normalizes `input` with `params` and re-measures the written file.
async fn normalize_and_remeasure(
    engine: &FfmpegEngine,
    input: &Path,
    params: LoudnormParams,
) -> (GainPlan, Measurement, Measurement) {
    let output = input.with_extension("normalized.wav");
    let (plan, after) = normalize(engine, input, &output, params).await;
    let again = measure(engine, &output).await.unwrap();
    let name = input.file_name().unwrap().to_string_lossy();
    eprintln!(
        "{name} → {params:?}: input {} LUFS / {} dBTP, plan {plan:?}, \
         re-measured {} LUFS / {} dBTP",
        after.input_i, after.input_tp, again.input_i, again.input_tp
    );
    // normalize reports the plan's computed values.
    assert_eq!(after.output_i, Some(plan.expected_i));
    assert_eq!(after.output_tp, Some(plan.expected_tp));
    assert_eq!(after.normalization_type, Some(NormalizationType::Linear));
    // The written file keeps the ceiling and matches the plan (D-27).
    assert!(
        again.input_tp <= params.tp + 0.1,
        "{name}: re-measured {} dBTP over the {} ceiling",
        again.input_tp,
        params.tp
    );
    assert!(
        (again.input_i - plan.expected_i).abs() <= 0.1,
        "{name}: re-measured {} LUFS, plan expected {}",
        again.input_i,
        plan.expected_i
    );
    let p = engine.probe(&output).await.unwrap();
    assert_eq!(p.codec, "pcm_s24le");
    assert_eq!(p.sample_rate, fixtures::RATE, "the source rate is kept");
    (plan, after, again)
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
    let (plan, _, again) = normalize_and_remeasure(&engine, &input, STREAMING).await;
    assert!(!plan.limited_by_peak);
    // D-08: within ±0.5 LU of the target, true peak ≤ ceiling + 0.1.
    assert!(
        (again.input_i - STREAMING.i).abs() <= 0.5,
        "re-measured {} LUFS",
        again.input_i
    );
}

/// The cases where loudnorm's own second pass would go dynamic (and
/// overshoot the ceiling after resampling): the plain gain keeps the
/// ceiling and lands exactly where the plan says.
#[tokio::test]
async fn second_pass_keeps_the_ceiling_where_loudnorm_would_go_dynamic() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = engine.ffmpeg();

    // Pink noise pushed to −8 LUFS: limited by the peak.
    let pink = dir.path().join("pink-loud.flac");
    ok(fixtures::pink_noise(ffmpeg, &pink, 20.0, &["-c:a", "flac"]));
    let loud = LoudnormParams {
        i: -8.0,
        tp: -1.0,
        lra: 11.0,
    };
    let (plan, _, _) = normalize_and_remeasure(&engine, &pink, loud).await;
    assert!(plan.limited_by_peak);
    assert!(plan.expected_i < loud.i);

    // A quiet, peaky, speech-like signal to −16 LUFS.
    let speech = dir.path().join("speech-like.wav");
    ok(fixtures::speech_like(ffmpeg, &speech, 20.0));
    let podcast = LoudnormParams {
        i: -16.0,
        tp: -1.0,
        lra: 11.0,
    };
    let (plan, _, _) = normalize_and_remeasure(&engine, &speech, podcast).await;
    assert!(plan.limited_by_peak);

    // A steady 1 kHz tone (LRA 0) to −14 LUFS: reaches the target.
    let tone = dir.path().join("tone.wav");
    ok(fixtures::ebu_tone(ffmpeg, &tone, -23.0, 20.0));
    let (plan, before, again) = normalize_and_remeasure(&engine, &tone, STREAMING).await;
    assert_eq!(before.input_lra, 0.0);
    assert!(!plan.limited_by_peak);
    assert!((again.input_i - STREAMING.i).abs() <= 0.1);
}

#[tokio::test]
async fn too_short_inputs_are_not_called_silent() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let short = dir.path().join("short.wav");
    ok(fixtures::ebu_tone(engine.ffmpeg(), &short, -23.0, 0.3));
    assert!(matches!(
        measure(&engine, &short).await,
        Err(EngineError::TooShort)
    ));
    // Just over one 400 ms block measures normally.
    let enough = dir.path().join("enough.wav");
    ok(fixtures::ebu_tone(engine.ffmpeg(), &enough, -23.0, 0.45));
    assert!(measure(&engine, &enough).await.unwrap().input_i.is_finite());
}

#[tokio::test]
async fn probe_reads_files_with_large_tags() {
    let Some(engine) = common::engine() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big-tags.flac");
    ok(fixtures::flac_with_big_tags(
        engine.ffmpeg(),
        &path,
        1024 * 1024,
    ));
    let p = engine.probe(&path).await.unwrap();
    assert!(p.has_audio);
    assert_eq!(p.codec, "flac");
    assert_eq!(p.sample_rate, fixtures::RATE);
    assert!(measure(&engine, &path).await.unwrap().input_i.is_finite());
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
    normalize(&engine, &weird, &out, STREAMING).await;
    assert!(out.is_file(), "output written under the unusual name");
    let again = measure(&engine, &out).await.unwrap();
    assert!((again.input_i - STREAMING.i).abs() <= 0.5);
}

/// A FIFO where ffmpeg should be fails the launch check at once (opening
/// it would wait for a writer forever).
#[cfg(unix)]
#[tokio::test]
async fn self_check_refuses_a_fifo_at_once() {
    let Some((_, ffprobe)) = common::engine_paths() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("ffmpeg");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let engine = FfmpegEngine::new(&fifo, ffprobe);
    let r = tokio::time::timeout(Duration::from_secs(5), engine.self_check()).await;
    match r {
        Ok(Err(EngineError::Damaged { problem, .. })) => {
            assert!(problem.contains("not a regular file"), "{problem}");
        }
        other => panic!("expected Damaged at once, got {other:?}"),
    }
    let cancel = CancellationToken::new();
    let r = tokio::time::timeout(
        Duration::from_secs(5),
        engine.measure(&dir.path().join("x.wav"), &STREAMING, &cancel),
    )
    .await;
    assert!(matches!(r, Ok(Err(EngineError::Spawn(_)))), "{r:?}");
}
