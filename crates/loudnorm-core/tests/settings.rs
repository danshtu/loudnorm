//! Settings behaviour through the public API, against real files.

use std::fs;
use std::path::{Path, PathBuf};

use loudnorm_core::settings::{
    Conflict, LoadOutcome, LoadWarning, Naming, OutputFormat, SaveLocation, Settings,
    SettingsStore, Target,
};
use serde_json::{Value, json};
use tempfile::TempDir;

fn temp_store() -> (TempDir, PathBuf, SettingsStore) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let store = SettingsStore::at(&path);
    (dir, path, store)
}

fn load_bytes(bytes: &[u8]) -> LoadOutcome {
    let (_dir, path, store) = temp_store();
    fs::write(&path, bytes).unwrap();
    store.load()
}

fn load_json(value: Value) -> LoadOutcome {
    load_bytes(value.to_string().as_bytes())
}

/// A folder path that is absolute on the current platform and does not exist.
fn missing_absolute_folder() -> PathBuf {
    std::env::temp_dir().join("loudnorm-test-missing-folder-/ünïcode 音声")
}

/// Settings in which every user-controlled field differs from its default.
fn non_default() -> Settings {
    Settings {
        version: 1,
        target: Target::Custom(-18.5),
        true_peak_dbtp: -2.5,
        loudness_range: 7.5,
        save_location: SaveLocation::Folder(missing_absolute_folder()),
        naming: Naming::OverwriteOriginal,
        on_conflict: Conflict::Skip,
        output_format: OutputFormat::Lossless,
        start_on_drop: false,
        notify_on_complete: false,
        defaults_note_dismissed: true,
    }
}

fn corrected(outcome: &LoadOutcome) -> &[&'static str] {
    match outcome.warnings.as_slice() {
        [LoadWarning::ValuesCorrected(fields)] => fields,
        other => panic!("expected only ValuesCorrected, got {other:?}"),
    }
}

/// Asserts that the only warning is `Corrupt`, and returns its backup path.
fn corrupt_backup(outcome: &LoadOutcome) -> PathBuf {
    assert_eq!(outcome.settings, Settings::default());
    match outcome.warnings.as_slice() {
        [
            LoadWarning::Corrupt {
                backup: Some(backup),
                error,
            },
        ] => {
            assert!(!error.is_empty());
            backup.clone()
        }
        other => panic!("expected only Corrupt with a backup, got {other:?}"),
    }
}

fn assert_unreadable(outcome: &LoadOutcome) {
    assert_eq!(outcome.settings, Settings::default());
    assert!(
        matches!(
            outcome.warnings.as_slice(),
            [LoadWarning::Unreadable { error }] if !error.is_empty()
        ),
        "{:?}",
        outcome.warnings
    );
}

/// The contents of every file in `dir`, sorted.
fn file_contents(dir: &Path) -> Vec<String> {
    let mut contents: Vec<String> = file_names(dir)
        .iter()
        .map(|name| fs::read_to_string(dir.join(name)).unwrap())
        .collect();
    contents.sort();
    contents
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn round_trips_fully_non_default_settings() {
    let (_dir, _path, store) = temp_store();
    for settings in [
        non_default(),
        Settings {
            naming: Naming::Suffix(" (loud) – 音".to_owned()),
            on_conflict: Conflict::Overwrite,
            ..non_default()
        },
    ] {
        store.save(&settings).unwrap();
        let outcome = store.load();
        assert_eq!(outcome.settings, settings);
        assert_eq!(outcome.warnings, []);
    }
}

#[test]
fn saved_file_is_pretty_snake_case_json() {
    let (_dir, path, store) = temp_store();
    store.save(&non_default()).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("{\n  \"version\": 1,\n"), "{text}");
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({
            "version": 1,
            "target": {"preset": "custom", "lufs": -18.5},
            "true_peak_dbtp": -2.5,
            "loudness_range": 7.5,
            "save_location": {"folder": missing_absolute_folder()},
            "naming": "overwrite_original",
            "on_conflict": "skip",
            "output_format": "lossless",
            "start_on_drop": false,
            "notify_on_complete": false,
            "defaults_note_dismissed": true,
        })
    );
}

#[test]
fn targets_serialize_readably() {
    for (target, expected) in [
        (Target::Streaming, r#"{"preset":"streaming"}"#),
        (Target::Podcast, r#"{"preset":"podcast"}"#),
        (Target::Broadcast, r#"{"preset":"broadcast"}"#),
        (Target::Custom(-18.0), r#"{"preset":"custom","lufs":-18.0}"#),
    ] {
        assert_eq!(serde_json::to_string(&target).unwrap(), expected);
        assert_eq!(serde_json::from_str::<Target>(expected).unwrap(), target);
    }
}

#[test]
fn save_always_writes_the_current_schema_version() {
    let (_dir, _path, store) = temp_store();
    store
        .save(&Settings {
            version: 99,
            ..Settings::default()
        })
        .unwrap();
    let outcome = store.load();
    assert_eq!(outcome.settings, Settings::default());
    assert_eq!(outcome.warnings, []);
}

#[test]
fn missing_file_gives_defaults_without_warning() {
    let (dir, _path, store) = temp_store();
    let outcome = store.load();
    assert_eq!(outcome.settings, Settings::default());
    assert_eq!(outcome.warnings, []);
    assert!(file_names(dir.path()).is_empty(), "load must not write");
}

#[test]
fn deleting_the_file_restores_defaults() {
    let (_dir, path, store) = temp_store();
    store.save(&non_default()).unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(store.load().settings, Settings::default());
}

#[test]
fn save_creates_missing_directories() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("a/b/settings.json"));
    store.save(&non_default()).unwrap();
    assert_eq!(store.load().settings, non_default());
}

#[test]
fn corrupt_files_give_defaults_and_are_backed_up() {
    let deeply_nested = "[".repeat(100_000);
    let cases: [&[u8]; 10] = [
        b"",
        b"{\"version\": 1,",
        b"not json",
        b"\xff\xfe\x00\x01",
        b"[1, 2]",
        b"null",
        // `NaN` is not JSON.
        b"{\"true_peak_dbtp\": NaN}",
        // `1e999` is valid JSON grammar, but serde_json rejects the whole
        // document because the number is out of range. This holds for unknown
        // keys too.
        b"{\"loudness_range\": 1e999}",
        b"{\"a_future_key\": 1e400}",
        deeply_nested.as_bytes(),
    ];
    for bytes in cases {
        let (dir, path, store) = temp_store();
        fs::write(&path, bytes).unwrap();

        let backup = corrupt_backup(&store.load());

        let names = file_names(dir.path());
        assert_eq!(names.len(), 1, "{names:?}");
        let seconds = names[0]
            .strip_prefix("settings.corrupt-")
            .and_then(|rest| rest.strip_suffix(".json"))
            .unwrap_or_else(|| panic!("unexpected backup name {}", names[0]));
        assert!(seconds.parse::<u64>().unwrap() > 1_700_000_000);
        assert_eq!(backup, dir.path().join(&names[0]));
        assert_eq!(fs::read(backup).unwrap(), bytes);

        // The bad file is gone, so the next launch is clean.
        assert_eq!(store.load().warnings, []);
    }
}

#[test]
fn repeated_corruption_keeps_every_backup() {
    let (dir, path, store) = temp_store();
    for contents in ["first", "second", "third"] {
        fs::write(&path, contents).unwrap();
        store.load();
    }
    assert_eq!(file_contents(dir.path()), ["first", "second", "third"]);
}

#[test]
fn only_the_newest_five_corrupt_backups_are_kept() {
    // These usually happen within one second, which exercises the counter. The
    // loop is long enough for counters to reach two digits.
    let (dir, path, store) = temp_store();
    for i in 0..14 {
        fs::write(&path, format!("bad {i:02}")).unwrap();
        let backup = corrupt_backup(&store.load());
        assert_eq!(fs::read_to_string(backup).unwrap(), format!("bad {i:02}"));
    }
    assert_eq!(
        file_contents(dir.path()),
        ["bad 09", "bad 10", "bad 11", "bad 12", "bad 13"]
    );
}

#[test]
fn pruning_goes_by_name_and_leaves_other_files_alone() {
    let (dir, path, store) = temp_store();
    let unrelated = [
        "notes.txt",
        "settings.corrupt-keep.json",
        "settings.v2-backup.json",
    ];
    // Written newest first, so modification times disagree with the names.
    let old = [
        "settings.corrupt-200.json",
        "settings.corrupt-100-10.json",
        "settings.corrupt-100-2.json",
        "settings.corrupt-100.json",
        "settings.corrupt-99-50.json",
        "settings.corrupt-9.json",
    ];
    for name in old.iter().chain(&unrelated) {
        fs::write(dir.path().join(name), "x").unwrap();
    }
    fs::write(&path, "bad").unwrap();
    let backup = corrupt_backup(&store.load());

    let mut expected: Vec<String> = old[..4]
        .iter()
        .chain(&unrelated)
        .map(|name| (*name).to_owned())
        .collect();
    expected.push(backup.file_name().unwrap().to_str().unwrap().to_owned());
    expected.sort();
    assert_eq!(file_names(dir.path()), expected);
}

#[test]
fn pruning_never_removes_the_backup_just_made() {
    // Backups dated in the future, as if the clock has since gone backwards.
    let (dir, path, store) = temp_store();
    for i in 0..5 {
        let name = format!("settings.corrupt-{}.json", 99_999_999_990_u64 + i);
        fs::write(dir.path().join(name), "x").unwrap();
    }
    fs::write(&path, "bad").unwrap();
    let backup = corrupt_backup(&store.load());
    assert_eq!(fs::read_to_string(backup).unwrap(), "bad");
    let names = file_names(dir.path());
    assert_eq!(names.len(), 5, "{names:?}");
    assert!(!names.contains(&"settings.corrupt-99999999990.json".to_owned()));
}

#[test]
fn byte_order_mark_is_accepted() {
    let outcome = load_bytes(b"\xEF\xBB\xBF{\"start_on_drop\": false}");
    assert!(!outcome.settings.start_on_drop);
    assert_eq!(outcome.warnings, []);
}

#[test]
fn a_directory_in_place_of_the_file_is_unreadable() {
    let (_dir, path, store) = temp_store();
    fs::create_dir(&path).unwrap();
    assert_unreadable(&store.load());
    assert!(path.is_dir(), "it must not be renamed as corrupt");
}

#[test]
fn an_oversized_file_is_corrupt_and_backed_up_whole() {
    let (_dir, path, store) = temp_store();
    // Valid JSON, so only its size makes it corrupt.
    let mut bytes = b"{\"start_on_drop\": false}".to_vec();
    bytes.resize(2 * 1024 * 1024, b' ');
    fs::write(&path, &bytes).unwrap();
    let backup = corrupt_backup(&store.load());
    assert_eq!(fs::read(backup).unwrap(), bytes);
    assert!(!path.exists());
}

#[test]
fn a_file_of_exactly_one_mebibyte_is_accepted() {
    let mut bytes = b"{\"start_on_drop\": false}".to_vec();
    bytes.resize(1024 * 1024, b' ');
    let outcome = load_bytes(&bytes);
    assert!(!outcome.settings.start_on_drop);
    assert_eq!(outcome.warnings, []);

    bytes.push(b' ');
    corrupt_backup(&load_bytes(&bytes));
}

#[test]
fn out_of_range_numbers_are_clamped() {
    for (key, input, expected) in [
        ("true_peak_dbtp", -9.1, -9.0),
        ("true_peak_dbtp", 0.1, 0.0),
        ("loudness_range", 0.9, 1.0),
        ("loudness_range", 50.1, 50.0),
        ("loudness_range", -1e300, 1.0),
    ] {
        let outcome = load_json(json!({ key: input }));
        assert_eq!(corrected(&outcome), [key], "{key} = {input}");
        let value = serde_json::to_value(&outcome.settings).unwrap();
        assert_eq!(value[key], json!(expected), "{key} = {input}");
    }
    for (input, expected) in [(-70.1, -70.0), (-4.9, -5.0), (12.0, -5.0)] {
        let outcome = load_json(json!({"target": {"preset": "custom", "lufs": input}}));
        assert_eq!(corrected(&outcome), ["target"], "lufs = {input}");
        assert_eq!(outcome.settings.target, Target::Custom(expected));
    }
}

#[test]
fn a_saved_nan_loads_as_the_default() {
    // serde_json writes non-finite numbers as `null`.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let (_dir, _path, store) = temp_store();
        store
            .save(&Settings {
                target: Target::Custom(bad),
                true_peak_dbtp: bad,
                loudness_range: bad,
                start_on_drop: false,
                ..Settings::default()
            })
            .unwrap();
        let outcome = store.load();
        assert_eq!(
            corrected(&outcome),
            ["target", "true_peak_dbtp", "loudness_range"]
        );
        assert_eq!(
            outcome.settings,
            Settings {
                start_on_drop: false,
                ..Settings::default()
            }
        );
    }
}

#[test]
fn one_wrong_typed_field_does_not_affect_the_others() {
    let keys = [
        "target",
        "true_peak_dbtp",
        "loudness_range",
        "save_location",
        "naming",
        "on_conflict",
        "output_format",
        "start_on_drop",
        "notify_on_complete",
        "defaults_note_dismissed",
    ];
    let good = serde_json::to_value(non_default()).unwrap();
    let defaults = serde_json::to_value(Settings::default()).unwrap();
    for key in keys {
        let mut file = good.clone();
        file[key] = json!([123]);
        let outcome = load_json(file);

        let mut expected = good.clone();
        expected[key] = defaults[key].clone();
        assert_eq!(corrected(&outcome), [key]);
        assert_eq!(
            serde_json::to_value(&outcome.settings).unwrap(),
            expected,
            "{key}"
        );
    }
}

#[test]
fn malformed_enum_values_fall_back() {
    for (key, bad) in [
        ("target", json!({"preset": "vinyl"})),
        ("target", json!({"preset": "custom"})),
        ("target", json!({"preset": "custom", "lufs": "-18"})),
        ("save_location", json!({"folder": 3})),
        ("naming", json!("suffix")),
        ("on_conflict", json!("ask")),
        ("start_on_drop", json!("false")),
        ("true_peak_dbtp", Value::Null),
    ] {
        let outcome = load_json(json!({ key: bad }));
        assert_eq!(corrected(&outcome), [key], "{bad}");
        assert_eq!(outcome.settings, Settings::default(), "{bad}");
    }
}

#[test]
fn missing_fields_default_silently() {
    let outcome = load_json(json!({"notify_on_complete": false}));
    assert_eq!(
        outcome.settings,
        Settings {
            notify_on_complete: false,
            ..Settings::default()
        }
    );
    assert_eq!(outcome.warnings, []);
}

#[test]
fn unknown_extra_keys_are_ignored() {
    let mut file = serde_json::to_value(non_default()).unwrap();
    file["theme"] = json!("dark");
    file["window"] = json!({"width": 800});
    let outcome = load_json(file);
    assert_eq!(outcome.settings, non_default());
    assert_eq!(outcome.warnings, []);
}

#[test]
fn newer_version_loads_per_field_with_a_warning_and_a_backup() {
    let (dir, path, store) = temp_store();
    let original = json!({
        "version": 2,
        "target": {"preset": "podcast"},
        "on_conflict": "a_future_option",
        "a_future_key": true,
    })
    .to_string();
    fs::write(&path, &original).unwrap();
    let backup = dir.path().join("settings.v2-backup.json");

    let outcome = store.load();
    assert_eq!(
        outcome.settings,
        Settings {
            target: Target::Podcast,
            ..Settings::default()
        }
    );
    assert_eq!(outcome.settings.version, 1);
    assert_eq!(
        outcome.warnings,
        [
            LoadWarning::NewerVersion {
                version: 2,
                backup: Some(backup.clone()),
            },
            LoadWarning::ValuesCorrected(vec!["on_conflict"]),
        ]
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    // Loading again is harmless, and the copy outlives a save.
    assert_eq!(store.load(), outcome);
    store.save(&outcome.settings).unwrap();
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    assert_eq!(
        file_names(dir.path()),
        ["settings.json", "settings.v2-backup.json"]
    );
}

#[test]
fn the_newer_version_backup_follows_the_latest_file() {
    let (dir, path, store) = temp_store();
    for contents in [r#"{"version": 3, "a": 1}"#, r#"{"version": 3, "a": 2}"#] {
        fs::write(&path, contents).unwrap();
        store.load();
        let backup = dir.path().join("settings.v3-backup.json");
        assert_eq!(fs::read_to_string(backup).unwrap(), contents);
    }
}

#[test]
fn a_very_large_version_is_still_newer() {
    for version in [u64::from(u32::MAX) + 1, u64::MAX] {
        let outcome = load_json(json!({"version": version}));
        assert!(
            matches!(
                outcome.warnings.as_slice(),
                [LoadWarning::NewerVersion { version: found, backup: Some(_) }]
                    if *found == version
            ),
            "{:?}",
            outcome.warnings
        );
    }
}

#[test]
fn a_version_that_is_not_a_positive_integer_is_corrected() {
    for version in [
        "2.0",
        "1.0",
        "\"2\"",
        "null",
        "0",
        "-1",
        "-0",
        "true",
        "[2]",
        "{}",
        // One more than u64::MAX, and far beyond it.
        "18446744073709551616",
        "1e300",
    ] {
        let (dir, path, store) = temp_store();
        fs::write(
            &path,
            format!("{{\"version\": {version}, \"start_on_drop\": false}}"),
        )
        .unwrap();
        let outcome = store.load();
        assert_eq!(corrected(&outcome), ["version"], "{version}");
        assert_eq!(outcome.settings.version, 1);
        assert!(!outcome.settings.start_on_drop, "{version}");
        assert_eq!(file_names(dir.path()), ["settings.json"], "{version}");
    }
}

#[test]
fn the_current_or_a_missing_version_is_silent() {
    for file in [json!({"version": 1}), json!({})] {
        let outcome = load_json(file);
        assert_eq!(outcome.settings, Settings::default());
        assert_eq!(outcome.warnings, []);
    }
}

#[test]
fn unknown_keys_inside_objects_are_ignored() {
    let folder = missing_absolute_folder();
    let outcome = load_json(json!({
        "target": {"preset": "custom", "lufs": -18.0, "future": 1},
        "naming": {"suffix": "_x", "future": {"nested": true}},
        "save_location": {"folder": folder, "future": "y"},
    }));
    assert_eq!(outcome.warnings, []);
    assert_eq!(outcome.settings.target, Target::Custom(-18.0));
    assert_eq!(outcome.settings.naming, Naming::Suffix("_x".to_owned()));
    assert_eq!(outcome.settings.save_location, SaveLocation::Folder(folder));
}

#[test]
fn objects_without_the_expected_key_fall_back() {
    for (key, bad) in [
        ("naming", json!({})),
        ("naming", json!({"future": "_x"})),
        ("naming", json!({"suffix": 3})),
        ("naming", json!(["_x"])),
        ("naming", json!({"overwrite_original": true})),
        ("save_location", json!({})),
        ("save_location", json!({"path": "/tmp"})),
        ("save_location", json!(["/tmp"])),
        ("save_location", json!("folder")),
    ] {
        let outcome = load_json(json!({ key: bad }));
        assert_eq!(corrected(&outcome), [key], "{bad}");
        assert_eq!(outcome.settings, Settings::default(), "{bad}");
    }
}

#[test]
fn sanitized_reports_and_fixes_every_invalid_field() {
    let invalid = Settings {
        version: 7,
        target: Target::Custom(3.0),
        true_peak_dbtp: f64::NAN,
        loudness_range: 80.0,
        save_location: SaveLocation::Folder(PathBuf::from("relative")),
        naming: Naming::Suffix("../x".to_owned()),
        start_on_drop: false,
        ..Settings::default()
    };
    let (fixed, fields) = invalid.sanitized();
    assert_eq!(
        fields,
        [
            "version",
            "target",
            "true_peak_dbtp",
            "loudness_range",
            "naming",
            "save_location",
        ]
    );
    assert_eq!(
        fixed,
        Settings {
            target: Target::Custom(-5.0),
            loudness_range: 50.0,
            start_on_drop: false,
            ..Settings::default()
        }
    );
    // A second pass has nothing left to do.
    assert_eq!(fixed.clone().sanitized(), (fixed, vec![]));
}

#[test]
fn sanitized_leaves_valid_settings_alone() {
    for settings in [Settings::default(), non_default()] {
        assert_eq!(settings.clone().sanitized(), (settings, vec![]));
    }
}

#[test]
fn invalid_suffixes_revert_to_the_default() {
    let mut bad: Vec<String> = [
        "", " ", "   ", "\u{a0}", "\u{3000}", ".", "..", "_a.", "_a ", "_a. ",
    ]
    .map(str::to_owned)
    .to_vec();
    for c in [
        '/', '\\', ':', '*', '?', '"', '<', '>', '|', '\0', '\n', '\t', '\u{7f}', '\u{85}',
    ]
    .into_iter()
    .chain('\u{202a}'..='\u{202e}')
    .chain('\u{2066}'..='\u{2069}')
    {
        bad.push(format!("_a{c}b"));
    }
    bad.push("a".repeat(65));
    bad.push("音".repeat(65));
    for suffix in bad {
        let outcome = load_json(json!({"naming": {"suffix": suffix}}));
        assert_eq!(corrected(&outcome), ["naming"], "{suffix:?}");
        assert_eq!(outcome.settings.naming, Naming::default(), "{suffix:?}");
    }
}

#[test]
fn unusual_but_valid_suffixes_are_kept() {
    let mut good: Vec<String> = [" x", ".x", "...x", "_v1.2", " (loud)"]
        .map(str::to_owned)
        .to_vec();
    // The neighbours of the two bidi control ranges.
    for c in ['\u{2029}', '\u{202f}', '\u{2065}', '\u{206a}'] {
        good.push(format!("_a{c}b"));
    }
    // The limit counts characters, not bytes.
    good.push("a".repeat(64));
    good.push("音".repeat(64));
    for suffix in good {
        let outcome = load_json(json!({"naming": {"suffix": suffix}}));
        assert_eq!(outcome.warnings, [], "{suffix:?}");
        assert_eq!(outcome.settings.naming, Naming::Suffix(suffix));
    }
}

#[test]
fn empty_or_relative_folders_revert_to_next_to_original() {
    for folder in ["", ".", "out", "../out", "~/Music"] {
        let outcome = load_json(json!({"save_location": {"folder": folder}}));
        assert_eq!(corrected(&outcome), ["save_location"], "{folder:?}");
        assert_eq!(outcome.settings.save_location, SaveLocation::NextToOriginal);
    }
}

#[test]
fn a_folder_containing_nul_reverts_to_next_to_original() {
    let folder = format!("{}\0x", missing_absolute_folder().to_str().unwrap());
    let outcome = load_json(json!({"save_location": {"folder": folder}}));
    assert_eq!(corrected(&outcome), ["save_location"]);
    assert_eq!(outcome.settings.save_location, SaveLocation::NextToOriginal);
}

/// A folder that is not valid Unicode is corrected, and never stops a save.
#[cfg(any(unix, windows))]
fn check_non_unicode_folder(name: std::ffi::OsString) {
    let folder = std::env::temp_dir().join(name);
    assert!(folder.is_absolute() && folder.to_str().is_none());
    let settings = Settings {
        save_location: SaveLocation::Folder(folder),
        start_on_drop: false,
        ..Settings::default()
    };
    let expected = Settings {
        start_on_drop: false,
        ..Settings::default()
    };
    assert_eq!(
        settings.clone().sanitized(),
        (expected.clone(), vec!["save_location"])
    );

    // Even a caller who forgot to sanitize can save.
    let (_dir, _path, store) = temp_store();
    store.save(&settings).unwrap();
    let outcome = store.load();
    assert_eq!(outcome.settings, expected);
    assert_eq!(outcome.warnings, []);
}

#[cfg(windows)]
#[test]
fn a_folder_with_an_unpaired_surrogate_is_corrected() {
    use std::os::windows::ffi::OsStringExt;
    check_non_unicode_folder(std::ffi::OsString::from_wide(&[0x61, 0xD800]));
}

#[test]
fn a_missing_absolute_folder_is_kept() {
    let folder = missing_absolute_folder();
    assert!(!folder.exists());
    let outcome = load_json(json!({"save_location": {"folder": folder}}));
    assert_eq!(outcome.settings.save_location, SaveLocation::Folder(folder));
    assert_eq!(outcome.warnings, []);
}

#[test]
fn consecutive_saves_leave_no_temp_files() {
    let (dir, _path, store) = temp_store();
    let mut settings = Settings::default();
    for i in 0..100 {
        settings.start_on_drop = i % 2 == 0;
        store.save(&settings).unwrap();
    }
    assert_eq!(file_names(dir.path()), ["settings.json"]);
    assert_eq!(store.load().settings, settings);
}

#[test]
fn a_failed_final_rename_leaves_no_temp_file() {
    let (dir, path, store) = temp_store();
    // A non-empty directory cannot be replaced by a file on any platform.
    fs::create_dir(&path).unwrap();
    fs::write(path.join("keep"), "").unwrap();
    assert!(store.save(&Settings::default()).is_err());
    assert_eq!(file_names(dir.path()), ["settings.json"]);
}

#[cfg(unix)]
mod unix {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// Applies `mode` to a path and restores the old permissions on drop, so
    /// the temporary directory can be removed even if a test fails.
    struct Mode(PathBuf, fs::Permissions);

    impl Mode {
        fn set(path: &Path, mode: u32) -> Self {
            let old = fs::metadata(path).unwrap().permissions();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
            Self(path.to_owned(), old)
        }
    }

    impl Drop for Mode {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, self.1.clone());
        }
    }

    // Windows is skipped: a read-only attribute on a directory does not stop
    // files being created in it, and chmod has no equivalent without ACLs.
    // These tests must not run as root, which ignores permission bits.

    #[test]
    fn read_only_config_dir_loads_defaults_and_fails_to_save() {
        let (dir, _path, store) = temp_store();
        let _mode = Mode::set(dir.path(), 0o500);

        let outcome = store.load();
        assert_eq!(outcome.settings, Settings::default());
        assert_eq!(outcome.warnings, []);

        let error = store.save(&non_default()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(file_names(dir.path()).is_empty());
    }

    #[test]
    fn read_only_config_dir_keeps_the_old_file_when_save_fails() {
        let (dir, _path, store) = temp_store();
        store.save(&non_default()).unwrap();
        let _mode = Mode::set(dir.path(), 0o500);

        assert!(store.save(&Settings::default()).is_err());
        assert_eq!(store.load().settings, non_default());
    }

    #[test]
    fn corrupt_file_in_a_read_only_dir_still_loads_defaults() {
        let (dir, path, store) = temp_store();
        fs::write(&path, "garbage").unwrap();
        let _mode = Mode::set(dir.path(), 0o500);

        let outcome = store.load();
        assert_eq!(outcome.settings, Settings::default());
        assert!(
            matches!(
                outcome.warnings.as_slice(),
                [LoadWarning::Corrupt { backup: None, .. }]
            ),
            "{:?}",
            outcome.warnings
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "garbage");
    }

    #[test]
    fn a_file_without_read_permission_is_unreadable() {
        let (_dir, path, store) = temp_store();
        store.save(&non_default()).unwrap();
        let _mode = Mode::set(&path, 0o000);

        assert_unreadable(&store.load());
    }

    #[test]
    fn newer_version_in_a_read_only_dir_loads_without_a_backup() {
        let (dir, path, store) = temp_store();
        fs::write(&path, r#"{"version": 2, "start_on_drop": false}"#).unwrap();
        let _mode = Mode::set(dir.path(), 0o500);

        let outcome = store.load();
        assert!(!outcome.settings.start_on_drop);
        assert_eq!(
            outcome.warnings,
            [LoadWarning::NewerVersion {
                version: 2,
                backup: None
            }]
        );
    }

    #[test]
    fn a_non_utf8_folder_is_corrected() {
        check_non_unicode_folder(OsString::from_vec(b"a\xff".to_vec()));
    }
}
