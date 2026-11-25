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
    let cases: [&[u8]; 9] = [
        b"",
        b"{\"version\": 1,",
        b"not json",
        b"\xff\xfe\x00\x01",
        b"[1, 2]",
        b"null",
        // JSON has no spelling for NaN or infinity.
        b"{\"true_peak_dbtp\": NaN}",
        b"{\"loudness_range\": 1e999}",
        deeply_nested.as_bytes(),
    ];
    for bytes in cases {
        let (dir, path, store) = temp_store();
        fs::write(&path, bytes).unwrap();

        let outcome = store.load();
        assert_eq!(outcome.settings, Settings::default());
        assert_eq!(outcome.warnings, [LoadWarning::Corrupt]);

        let names = file_names(dir.path());
        assert_eq!(names.len(), 1, "{names:?}");
        let seconds = names[0]
            .strip_prefix("settings.corrupt-")
            .and_then(|rest| rest.strip_suffix(".json"))
            .unwrap_or_else(|| panic!("unexpected backup name {}", names[0]));
        assert!(seconds.parse::<u64>().unwrap() > 1_700_000_000);
        assert_eq!(fs::read(dir.path().join(&names[0])).unwrap(), bytes);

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
    let mut backups: Vec<String> = file_names(dir.path())
        .iter()
        .map(|name| fs::read_to_string(dir.path().join(name)).unwrap())
        .collect();
    backups.sort();
    assert_eq!(backups, ["first", "second", "third"]);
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
    let outcome = store.load();
    assert_eq!(outcome.settings, Settings::default());
    assert_eq!(outcome.warnings, [LoadWarning::Unreadable]);
    assert!(path.is_dir(), "it must not be renamed as corrupt");
}

#[test]
fn an_oversized_file_is_unreadable() {
    let outcome = load_bytes(&vec![b' '; 2 * 1024 * 1024]);
    assert_eq!(outcome.settings, Settings::default());
    assert_eq!(outcome.warnings, [LoadWarning::Unreadable]);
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
fn newer_version_loads_per_field_with_a_warning() {
    let outcome = load_json(json!({
        "version": 2,
        "target": {"preset": "podcast"},
        "on_conflict": "a_future_option",
        "a_future_key": true,
    }));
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
            LoadWarning::NewerVersion(2),
            LoadWarning::ValuesCorrected(vec!["on_conflict"]),
        ]
    );
}

#[test]
fn a_huge_version_number_saturates() {
    let outcome = load_json(json!({"version": u64::MAX}));
    assert_eq!(outcome.warnings, [LoadWarning::NewerVersion(u32::MAX)]);
}

#[test]
fn invalid_suffixes_revert_to_the_default() {
    let mut bad = vec![String::new()];
    for c in [
        '/', '\\', ':', '*', '?', '"', '<', '>', '|', '\0', '\n', '\t', '\u{7f}', '\u{85}',
    ] {
        bad.push(format!("_a{c}b"));
    }
    for suffix in bad {
        let outcome = load_json(json!({"naming": {"suffix": suffix}}));
        assert_eq!(corrected(&outcome), ["naming"], "{suffix:?}");
        assert_eq!(outcome.settings.naming, Naming::default(), "{suffix:?}");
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
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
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
        assert_eq!(outcome.warnings, [LoadWarning::Corrupt]);
        assert_eq!(fs::read_to_string(&path).unwrap(), "garbage");
    }

    #[test]
    fn a_file_without_read_permission_is_unreadable() {
        let (_dir, path, store) = temp_store();
        store.save(&non_default()).unwrap();
        let _mode = Mode::set(&path, 0o000);

        let outcome = store.load();
        assert_eq!(outcome.settings, Settings::default());
        assert_eq!(outcome.warnings, [LoadWarning::Unreadable]);
    }

    #[test]
    fn a_non_utf8_folder_fails_to_save_and_keeps_the_old_file() {
        let (dir, _path, store) = temp_store();
        store.save(&non_default()).unwrap();
        let settings = Settings {
            save_location: SaveLocation::Folder(PathBuf::from(OsStr::from_bytes(b"/tmp/\xff"))),
            ..Settings::default()
        };

        assert!(store.save(&settings).is_err());
        assert_eq!(store.load().settings, non_default());
        assert_eq!(file_names(dir.path()), ["settings.json"]);
    }
}
