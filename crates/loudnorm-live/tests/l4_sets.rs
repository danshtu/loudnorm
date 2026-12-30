//! Integration tests verifying every L4 Sets & Settings gate requirement (`05` §2, `03` §5).

use std::fs;
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;

#[cfg(target_os = "macos")]
use loudnorm_live::set::clone::CopyKind;
use loudnorm_live::set::{
    AUDIO_DIR, CURRENT_SET_VERSION, OpenWarning, SET_EXTENSION, SET_MANIFEST, SaveOutcome,
    SetError, add_audio_file, copy_linked_files_in, create_set, duplicate_set, list_sets,
    open_from_disk, open_set, rename_set, resolve_track_path, save_set, track_waveform_path,
};
use loudnorm_live::settings::{
    LiveSettings, SettingsWarning, ViewMode, load_settings, save_settings,
};
use loudnorm_live::types::{Color, Loudness, OutputId, Sha256, Track, TrackId, TrackSource};
use loudnorm_live::waveform::{BLOCK_FRAMES, Waveform, WaveformBucket};

#[test]
fn set_moved_without_originals_and_opened_from_removed_usb_opens_ready() {
    let dir = tempfile::tempdir().unwrap();
    let downloads = dir.path().join("Downloads");
    let mac_a_sets = dir.path().join("MacA");
    let usb = dir.path().join("USB");
    let mac_b_sets = dir.path().join("MacB");
    fs::create_dir_all(&downloads).unwrap();
    fs::create_dir_all(&usb).unwrap();

    // Create original audio in Downloads on Mac A.
    let orig_song = downloads.join("Opener.wav");
    fs::write(&orig_song, vec![42u8; 64 * 1024]).unwrap();

    let mut set = create_set(&mac_a_sets, "Sunday, Dec 27").unwrap();
    assert_eq!(
        set.folder.extension().and_then(|e| e.to_str()),
        Some(SET_EXTENSION)
    );

    let (source, copy_kind) = add_audio_file(&set, &orig_song, true).unwrap();
    assert!(matches!(source, TrackSource::Copied(_)));
    #[cfg(target_os = "macos")]
    assert_eq!(
        copy_kind,
        Some(CopyKind::Cloned),
        "expected APFS clonefile on macOS same-volume copy"
    );
    let _ = copy_kind;

    let tid = TrackId("t1".into());
    let wf = Waveform {
        sample_rate: 48_000,
        block_frames: BLOCK_FRAMES as u32,
        total_frames: 48_000 * 3,
        buckets: vec![WaveformBucket::from_metrics(0.5, 0.3, -18.0)],
    };
    wf.save_atomic(&track_waveform_path(&set.folder, &tid))
        .unwrap();

    set.doc.tracks.push(Track {
        id: tid.clone(),
        name: "Opener".into(),
        color: Color::Rose,
        continues: false,
        source,
        sha256: Some(Sha256([0xab; 32])),
        duration_ms: Some(180_000),
        loudness: Some(Loudness {
            integrated: -14.2,
            true_peak: -0.5,
        }),
        extra: serde_json::Map::new(),
    });
    set.doc.next = Some(tid.clone());
    save_set(&mut set).unwrap();

    // Delete original in Downloads completely!
    fs::remove_file(&orig_song).unwrap();

    // Copy set to USB stick (via duplicate/open_from_disk), then copy from USB to Mac B.
    let usb_copy = open_from_disk(&set.folder, &usb).unwrap();
    let mac_b_set = open_from_disk(&usb_copy.folder, &mac_b_sets).unwrap();

    // Remove the USB stick completely!
    fs::remove_dir_all(&usb).unwrap();

    // Reopen on Mac B: every track, audio file, loudness, and waveform must be ready.
    let reopened = open_set(&mac_b_set.folder).unwrap();
    assert_eq!(reopened.doc.name, "Sunday, Dec 27");
    assert_eq!(reopened.doc.tracks.len(), 1);
    let t = &reopened.doc.tracks[0];
    assert!(t.loudness.is_some());
    let audio_path = resolve_track_path(&reopened.folder, &t.source);
    assert!(audio_path.is_file());
    assert_eq!(fs::read(&audio_path).unwrap().len(), 64 * 1024);
    let loaded_wf = Waveform::load(&track_waveform_path(&reopened.folder, &t.id)).unwrap();
    assert_eq!(loaded_wf, wf);

    // Opening a second copy with the same name onto Mac B must keep both sets (never overwrite).
    let second_copy = open_from_disk(&set.folder, &mac_b_sets).unwrap();
    assert_ne!(second_copy.folder, mac_b_set.folder);
    assert_eq!(list_sets(&mac_b_sets).unwrap().len(), 2);
}

#[test]
fn duplicate_uses_clones_and_fresh_id_and_linked_can_be_copied_in() {
    let dir = tempfile::tempdir().unwrap();
    let ext_audio = dir.path().join("Talk bed.wav");
    fs::write(&ext_audio, vec![7u8; 32 * 1024]).unwrap();

    let root = dir.path().join("Sets");
    let mut set = create_set(&root, "Week 1").unwrap();
    let (linked_src, kind) = add_audio_file(&set, &ext_audio, false).unwrap();
    assert!(kind.is_none());
    assert!(matches!(linked_src, TrackSource::Linked(_)));

    set.doc.tracks.push(Track {
        id: TrackId("t1".into()),
        name: "Talk bed".into(),
        color: Color::Grey,
        continues: false,
        source: linked_src,
        sha256: None,
        duration_ms: Some(60_000),
        loudness: None,
        extra: serde_json::Map::new(),
    });
    save_set(&mut set).unwrap();

    let summaries = list_sets(&root).unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].linked_count, 1);

    let copied_n = copy_linked_files_in(&mut set).unwrap();
    assert_eq!(copied_n, 1);
    assert!(matches!(set.doc.tracks[0].source, TrackSource::Copied(_)));

    let (mut dup, kinds) = duplicate_set(&set.folder, &root, "Week 2").unwrap();
    assert_ne!(dup.doc.id, set.doc.id);
    assert_eq!(dup.doc.name, "Week 2");
    assert!(!kinds.is_empty());
    #[cfg(target_os = "macos")]
    assert!(
        kinds.iter().all(|&k| k == CopyKind::Cloned),
        "expected APFS clones when duplicating set on macOS: {kinds:?}"
    );

    rename_set(&mut dup, "Week 2 Final").unwrap();
    assert_eq!(dup.doc.name, "Week 2 Final");
    assert!(dup.folder.ends_with("Week 2 Final.loudnormset"));
}

#[test]
fn corrupt_newer_version_conflict_and_unknown_fields_are_handled_safely() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Sets");

    // 1. Unknown fields are preserved on save.
    let mut set = create_set(&root, "Extras").unwrap();
    set.doc
        .extra
        .insert("future_flag".into(), serde_json::json!(true));
    save_set(&mut set).unwrap();
    let reopened = open_set(&set.folder).unwrap();
    assert_eq!(
        reopened.doc.extra.get("future_flag"),
        Some(&serde_json::json!(true))
    );

    // 2. External conflict (e.g. cloud sync) keeps both versions.
    let manifest = set.folder.join(SET_MANIFEST);
    let mut external_doc = set.doc.clone();
    external_doc.name = "Edited on another Mac".into();
    fs::write(&manifest, serde_json::to_vec_pretty(&external_doc).unwrap()).unwrap();
    set.doc.name = "Edited locally".into();
    let outcome = save_set(&mut set).unwrap();
    assert!(matches!(
        outcome,
        SaveOutcome::SavedWithConflictBackup { conflict_backup } if conflict_backup.is_file()
    ));

    // 3. Newer schema version opens read-only and refuses save.
    let future_dir = root.join("Future.loudnormset");
    fs::create_dir_all(&future_dir).unwrap();
    fs::write(
        future_dir.join(SET_MANIFEST),
        r#"{"version": 99, "id": "f1", "name": "Future", "edited": "2027-01-01T00:00:00Z", "tracks": []}"#,
    )
    .unwrap();
    let mut future = open_set(&future_dir).unwrap();
    assert!(future.read_only);
    assert_eq!(
        future.warning,
        Some(OpenWarning::NewerVersionReadOnly { version: 99 })
    );
    assert!(matches!(
        save_set(&mut future),
        Err(SetError::ReadOnlyNewerVersion(99))
    ));

    // 4. Corrupt set.json is backed up and tracks are rebuilt from Audio/.
    let broken_dir = root.join("Broken.loudnormset");
    fs::create_dir_all(broken_dir.join(AUDIO_DIR)).unwrap();
    fs::write(broken_dir.join(AUDIO_DIR).join("Song A.mp3"), b"audio-a").unwrap();
    fs::write(broken_dir.join(AUDIO_DIR).join("Song B.wav"), b"audio-b").unwrap();
    fs::write(broken_dir.join(SET_MANIFEST), b"{not valid json!!!").unwrap();

    let rebuilt = open_set(&broken_dir).unwrap();
    assert_eq!(rebuilt.doc.version, CURRENT_SET_VERSION);
    assert_eq!(rebuilt.doc.tracks.len(), 2);
    assert!(matches!(
        rebuilt.warning,
        Some(OpenWarning::RebuiltFromAudio { ref backup }) if backup.is_file()
    ));
}

/// Real `kill -9` survival test: spawns this test binary in helper mode saving `set.json`
/// continuously, sends `SIGKILL` mid-save, and verifies `set.json` opens cleanly afterwards.
#[cfg(unix)]
#[test]
fn atomic_save_survives_kill_9() {
    if let Ok(target) = std::env::var("L4_KILL9_HELPER_DIR") {
        let mut set = open_set(&PathBuf::from(target)).unwrap();
        for i in 0..5000u32 {
            set.doc.name = format!("Iteration {i}");
            save_set(&mut set).unwrap();
        }
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let set = create_set(dir.path(), "Kill9 Set").unwrap();
    let exe = std::env::current_exe().unwrap();

    let mut child = Command::new(exe)
        .args(["--exact", "atomic_save_survives_kill_9", "--nocapture"])
        .env("L4_KILL9_HELPER_DIR", &set.folder)
        .spawn()
        .expect("spawn helper");

    std::thread::sleep(std::time::Duration::from_millis(60));
    let _ = child.kill(); // SIGKILL on Unix (`kill -9`)
    let _ = child.wait();

    // After SIGKILL mid-save, `set.json` MUST still parse cleanly with zero corruption warning!
    let reopened = open_set(&set.folder).unwrap();
    assert!(
        reopened.warning.is_none(),
        "set.json was corrupted by kill -9: {:?}",
        reopened.warning
    );
    assert!(
        reopened.doc.name == "Kill9 Set" || reopened.doc.name.starts_with("Iteration "),
        "unexpected name: {}",
        reopened.doc.name
    );
}

#[test]
fn live_settings_round_trip_sanitize_and_backup_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");

    let s = LiveSettings {
        house_level_lufs: -99.0, // clamped to -30
        peak_ceiling_db: 5.0,    // clamped to 0
        crossfade_secs: -2.0,    // clamped to 0
        fade_in_on_launch: true,
        fade_out_secs: 999.0, // clamped to 30
        copy_audio_into_set: false,
        main_output: Some(OutputId("dev-1".into())),
        preview_output: Some(OutputId("dev-1".into())), // same as main -> cleared!
        view_mode: ViewMode::List,
        ..LiveSettings::default()
    };
    save_settings(&path, &s).unwrap();
    let (loaded, warn) = load_settings(&path);
    assert!(warn.is_none());
    assert_eq!(loaded.house_level_lufs, -30.0);
    assert_eq!(loaded.peak_ceiling_db, 0.0);
    assert_eq!(loaded.crossfade_secs, 0.0);
    assert_eq!(loaded.fade_out_secs, 30.0);
    assert!(loaded.fade_in_on_launch);
    assert!(!loaded.copy_audio_into_set);
    assert_eq!(loaded.main_output, Some(OutputId("dev-1".into())));
    assert_eq!(loaded.preview_output, None);
    assert_eq!(loaded.view_mode, ViewMode::List);

    // Corrupt settings -> defaults + backup.
    fs::write(&path, b"corrupt!!!").unwrap();
    let (def, warn) = load_settings(&path);
    assert_eq!(def, LiveSettings::default());
    assert!(matches!(
        warn,
        Some(SettingsWarning::Corrupt {
            backup: Some(ref b),
            ..
        }) if b.is_file()
    ));
}
