//! Application settings: defaults, validation, loading and saving.
//!
//! Settings are safe to lose (handoff §5, decision 8). [`SettingsStore::load`]
//! always returns usable settings, and [`SettingsStore::save`] replaces the file
//! atomically.
//!
//! # File format
//!
//! `settings.json` lives in the platform's per-user config directory. It is
//! pretty-printed JSON with snake_case keys. These are the defaults:
//!
//! ```json
//! {
//!   "version": 1,
//!   "target": { "preset": "streaming" },
//!   "true_peak_dbtp": -1.0,
//!   "loudness_range": 11.0,
//!   "save_location": "next_to_original",
//!   "naming": { "suffix": "_normalized" },
//!   "on_conflict": "rename_with_counter",
//!   "output_format": "same_as_input",
//!   "start_on_drop": true,
//!   "notify_on_complete": true,
//!   "defaults_note_dismissed": false
//! }
//! ```
//!
//! | Key | Values |
//! |---|---|
//! | `version` | Schema version, currently `1` |
//! | `target` | `{"preset":"streaming"}` (−14 LUFS), `{"preset":"podcast"}` (−16), `{"preset":"broadcast"}` (−23), or `{"preset":"custom","lufs":-18.0}` with `lufs` in −70…−5 |
//! | `true_peak_dbtp` | Number in −9…0 |
//! | `loudness_range` | Number in 1…50 |
//! | `save_location` | `"next_to_original"`, or `{"folder":"<absolute path>"}` |
//! | `naming` | `{"suffix":"<text>"}`, or `"overwrite_original"`. The suffix is not empty and has no control characters and none of `/ \ : * ? " < > \|` |
//! | `on_conflict` | `"rename_with_counter"`, `"overwrite"`, `"skip"` |
//! | `output_format` | `"same_as_input"`, `"lossless"` |
//! | `start_on_drop`, `notify_on_complete`, `defaults_note_dismissed` | `true` or `false` |
//!
//! # Loading rules
//!
//! Each field is read on its own. A missing field takes its default silently. A
//! wrong-typed or invalid field takes its default, and an out-of-range number is
//! clamped; both are reported in [`LoadWarning::ValuesCorrected`]. Unknown keys
//! are ignored. A file that is not a JSON object is set aside as
//! `settings.corrupt-<unix-seconds>.json`.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tempfile::NamedTempFile;

/// The schema version this build reads and writes.
pub const SCHEMA_VERSION: u32 = 1;
/// The default file name suffix.
pub const DEFAULT_SUFFIX: &str = "_normalized";

const CUSTOM_LUFS_RANGE: (f64, f64) = (-70.0, -5.0);
const TRUE_PEAK_RANGE: (f64, f64) = (-9.0, 0.0);
const LOUDNESS_RANGE_RANGE: (f64, f64) = (1.0, 50.0);
const FORBIDDEN_SUFFIX_CHARS: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
const FILE_NAME: &str = "settings.json";
/// A real settings file is well under 1 KiB. The cap stops a bogus huge file
/// from exhausting memory at launch.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Everything the user can configure (handoff §4.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Schema version, currently [`SCHEMA_VERSION`].
    pub version: u32,
    pub target: Target,
    /// True peak ceiling in dBTP.
    pub true_peak_dbtp: f64,
    /// Loudness range target in LU.
    pub loudness_range: f64,
    pub save_location: SaveLocation,
    pub naming: Naming,
    pub on_conflict: Conflict,
    pub output_format: OutputFormat,
    pub start_on_drop: bool,
    pub notify_on_complete: bool,
    /// Whether the one-time note explaining the defaults has been dismissed.
    pub defaults_note_dismissed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            target: Target::Streaming,
            true_peak_dbtp: -1.0,
            loudness_range: 11.0,
            save_location: SaveLocation::NextToOriginal,
            naming: Naming::default(),
            on_conflict: Conflict::RenameWithCounter,
            output_format: OutputFormat::SameAsInput,
            start_on_drop: true,
            notify_on_complete: true,
            defaults_note_dismissed: false,
        }
    }
}

/// The loudness target.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(from = "TargetRepr", into = "TargetRepr")]
pub enum Target {
    #[default]
    Streaming,
    Podcast,
    Broadcast,
    /// Integrated loudness in LUFS.
    Custom(f64),
}

impl Target {
    /// The integrated loudness to normalize to, in LUFS.
    pub fn lufs(&self) -> f64 {
        match *self {
            Self::Streaming => -14.0,
            Self::Podcast => -16.0,
            Self::Broadcast => -23.0,
            Self::Custom(lufs) => lufs,
        }
    }
}

/// The JSON shape of [`Target`]. Serde cannot internally tag a bare `f64`.
#[derive(Serialize, Deserialize)]
#[serde(tag = "preset", rename_all = "snake_case")]
enum TargetRepr {
    Streaming,
    Podcast,
    Broadcast,
    Custom { lufs: f64 },
}

impl From<TargetRepr> for Target {
    fn from(repr: TargetRepr) -> Self {
        match repr {
            TargetRepr::Streaming => Self::Streaming,
            TargetRepr::Podcast => Self::Podcast,
            TargetRepr::Broadcast => Self::Broadcast,
            TargetRepr::Custom { lufs } => Self::Custom(lufs),
        }
    }
}

impl From<Target> for TargetRepr {
    fn from(target: Target) -> Self {
        match target {
            Target::Streaming => Self::Streaming,
            Target::Podcast => Self::Podcast,
            Target::Broadcast => Self::Broadcast,
            Target::Custom(lufs) => Self::Custom { lufs },
        }
    }
}

/// Where normalized copies are written.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveLocation {
    #[default]
    NextToOriginal,
    /// A fixed folder, as an absolute path.
    Folder(PathBuf),
}

/// How output files are named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Naming {
    /// Append this text to the file stem.
    Suffix(String),
    OverwriteOriginal,
}

impl Default for Naming {
    fn default() -> Self {
        Self::Suffix(DEFAULT_SUFFIX.to_owned())
    }
}

/// What to do when the output file already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Conflict {
    #[default]
    RenameWithCounter,
    Overwrite,
    Skip,
}

/// The format of the output file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    #[default]
    SameAsInput,
    Lossless,
}

/// The result of [`SettingsStore::load`].
#[derive(Debug, Clone, PartialEq)]
pub struct LoadOutcome {
    pub settings: Settings,
    pub warnings: Vec<LoadWarning>,
}

/// A problem that [`SettingsStore::load`] recovered from.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadWarning {
    /// The file was not a JSON object. It was renamed if possible.
    #[error("the settings file was damaged, so default settings are in use")]
    Corrupt,
    /// The file exists, or may exist, but could not be read.
    #[error("the settings file could not be read, so default settings are in use")]
    Unreadable,
    /// These fields (JSON key names) were clamped or reset to their defaults.
    #[error("some settings were invalid and have been corrected: {}", .0.join(", "))]
    ValuesCorrected(Vec<&'static str>),
    /// The file was written with this newer schema version.
    #[error("the settings file is from a newer version of the app (schema version {0})")]
    NewerVersion(u32),
}

/// Reads and writes the settings file.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    /// `None` when the platform reports no home directory.
    path: Option<PathBuf>,
}

impl SettingsStore {
    /// The store in the platform's per-user config directory.
    ///
    /// If the platform has no home directory, loading yields the defaults with
    /// [`LoadWarning::Unreadable`] and saving fails. Nothing is written to a
    /// guessed location.
    pub fn at_default_location() -> Self {
        let path = directories::ProjectDirs::from("io.github", "danshtu", "loudnorm")
            .map(|dirs| dirs.config_dir().join(FILE_NAME));
        Self { path }
    }

    /// A store backed by the file at `path`.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
        }
    }

    /// Loads the settings. This never fails: every problem falls back to
    /// defaults and is described in [`LoadOutcome::warnings`].
    ///
    /// A file that is not a JSON object is also renamed, so that a later save
    /// does not destroy it.
    pub fn load(&self) -> LoadOutcome {
        let Some(path) = &self.path else {
            return defaults_with(LoadWarning::Unreadable);
        };
        let bytes = match read_settings_file(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return LoadOutcome {
                    settings: Settings::default(),
                    warnings: Vec::new(),
                };
            }
            Err(_) => return defaults_with(LoadWarning::Unreadable),
        };
        // Some Windows editors prepend a byte order mark, which is not JSON.
        let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        match serde_json::from_slice::<Map<String, Value>>(json) {
            Ok(map) => from_map(map),
            Err(_) => {
                set_aside(path);
                defaults_with(LoadWarning::Corrupt)
            }
        }
    }

    /// Saves the settings, creating the config directory if needed.
    ///
    /// The data goes to a temporary file in the same directory, is synced, and
    /// is then renamed over the old file. A crash leaves either the old file or
    /// the new one. The file is always labelled with [`SCHEMA_VERSION`],
    /// whatever `settings.version` holds.
    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        let path = self.path.as_deref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no per-user config directory is available",
            )
        })?;
        let dir = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let current = Settings {
            version: SCHEMA_VERSION,
            ..settings.clone()
        };
        let mut json = serde_json::to_vec_pretty(&current)?;
        json.push(b'\n');

        fs::create_dir_all(dir)?;
        // Dropping the temporary file on any early return deletes it.
        let mut temp = NamedTempFile::new_in(dir)?;
        temp.write_all(&json)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
}

fn defaults_with(warning: LoadWarning) -> LoadOutcome {
    LoadOutcome {
        settings: Settings::default(),
        warnings: vec![warning],
    }
}

fn read_settings_file(path: &Path) -> io::Result<Vec<u8>> {
    // Checked before opening: opening a FIFO would block the launch forever.
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::other("settings path is not a regular file"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::other("settings file is too large"));
    }
    Ok(bytes)
}

/// Renames a corrupt file out of the way. Best effort: failure is ignored.
fn set_aside(path: &Path) {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let mut backup = path.with_file_name(format!("settings.corrupt-{seconds}.json"));
    // Keep an earlier backup made within the same second.
    let mut counter = 1;
    while backup.exists() && counter < 100 {
        backup = path.with_file_name(format!("settings.corrupt-{seconds}-{counter}.json"));
        counter += 1;
    }
    let _ = fs::rename(path, backup);
}

/// Builds settings field by field, so one bad value cannot discard the others.
fn from_map(mut map: Map<String, Value>) -> LoadOutcome {
    fn take<T: DeserializeOwned>(
        map: &mut Map<String, Value>,
        key: &'static str,
        slot: &mut T,
        corrected: &mut Vec<&'static str>,
    ) {
        if let Some(value) = map.remove(key) {
            match serde_json::from_value(value) {
                Ok(parsed) => *slot = parsed,
                Err(_) => corrected.push(key),
            }
        }
    }

    let newer = map
        .get("version")
        .and_then(Value::as_u64)
        .filter(|&version| version > u64::from(SCHEMA_VERSION))
        .map(|version| u32::try_from(version).unwrap_or(u32::MAX));

    // `version` stays at SCHEMA_VERSION: it describes what we hold and will save.
    let mut s = Settings::default();
    let mut corrected = Vec::new();
    let c = &mut corrected;
    take(&mut map, "target", &mut s.target, c);
    take(&mut map, "true_peak_dbtp", &mut s.true_peak_dbtp, c);
    take(&mut map, "loudness_range", &mut s.loudness_range, c);
    take(&mut map, "save_location", &mut s.save_location, c);
    take(&mut map, "naming", &mut s.naming, c);
    take(&mut map, "on_conflict", &mut s.on_conflict, c);
    take(&mut map, "output_format", &mut s.output_format, c);
    take(&mut map, "start_on_drop", &mut s.start_on_drop, c);
    take(&mut map, "notify_on_complete", &mut s.notify_on_complete, c);
    take(
        &mut map,
        "defaults_note_dismissed",
        &mut s.defaults_note_dismissed,
        c,
    );
    sanitize(&mut s, c);

    let mut warnings = Vec::new();
    if let Some(version) = newer {
        warnings.push(LoadWarning::NewerVersion(version));
    }
    if !corrected.is_empty() {
        warnings.push(LoadWarning::ValuesCorrected(corrected));
    }
    LoadOutcome {
        settings: s,
        warnings,
    }
}

/// Brings every value into its allowed range, recording the fields it changed.
fn sanitize(s: &mut Settings, corrected: &mut Vec<&'static str>) {
    let defaults = Settings::default();

    if let Target::Custom(lufs) = s.target {
        let fixed = if lufs.is_finite() {
            Target::Custom(lufs.clamp(CUSTOM_LUFS_RANGE.0, CUSTOM_LUFS_RANGE.1))
        } else {
            defaults.target
        };
        // NaN never equals itself, so it is always reported.
        if fixed != s.target {
            s.target = fixed;
            corrected.push("target");
        }
    }

    for (key, value, default, range) in [
        (
            "true_peak_dbtp",
            &mut s.true_peak_dbtp,
            defaults.true_peak_dbtp,
            TRUE_PEAK_RANGE,
        ),
        (
            "loudness_range",
            &mut s.loudness_range,
            defaults.loudness_range,
            LOUDNESS_RANGE_RANGE,
        ),
    ] {
        let fixed = if value.is_finite() {
            value.clamp(range.0, range.1)
        } else {
            default
        };
        // NaN never equals itself, so it is always reported.
        if fixed != *value {
            *value = fixed;
            corrected.push(key);
        }
    }

    if matches!(&s.naming, Naming::Suffix(suffix) if !is_valid_suffix(suffix)) {
        s.naming = defaults.naming;
        corrected.push("naming");
    }

    // An empty path is also relative. A missing absolute folder is kept: the
    // pipeline reports it when it tries to write there.
    if matches!(&s.save_location, SaveLocation::Folder(path) if !path.is_absolute()) {
        s.save_location = defaults.save_location;
        corrected.push("save_location");
    }
}

fn is_valid_suffix(suffix: &str) -> bool {
    !suffix.is_empty()
        && !suffix
            .chars()
            .any(|c| c.is_control() || FORBIDDEN_SUFFIX_CHARS.contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_handoff() {
        // Handoff §4.2, field by field.
        let s = Settings::default();
        assert_eq!(s.version, 1);
        assert_eq!(s.target, Target::Streaming);
        assert_eq!(s.target.lufs(), -14.0);
        assert_eq!(s.true_peak_dbtp, -1.0);
        assert_eq!(s.loudness_range, 11.0);
        assert_eq!(s.save_location, SaveLocation::NextToOriginal);
        assert_eq!(s.naming, Naming::Suffix("_normalized".to_owned()));
        assert_eq!(s.on_conflict, Conflict::RenameWithCounter);
        assert_eq!(s.output_format, OutputFormat::SameAsInput);
        assert!(s.start_on_drop);
        assert!(s.notify_on_complete);
        assert!(!s.defaults_note_dismissed);
    }

    #[test]
    fn target_presets_have_the_specified_loudness() {
        assert_eq!(Target::Streaming.lufs(), -14.0);
        assert_eq!(Target::Podcast.lufs(), -16.0);
        assert_eq!(Target::Broadcast.lufs(), -23.0);
        assert_eq!(Target::Custom(-18.5).lufs(), -18.5);
    }

    // JSON cannot spell NaN or infinity, so these exercise `sanitize` directly.
    #[test]
    fn non_finite_numbers_fall_back_to_defaults() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut s = Settings {
                target: Target::Custom(bad),
                true_peak_dbtp: bad,
                loudness_range: bad,
                ..Settings::default()
            };
            let mut corrected = Vec::new();
            sanitize(&mut s, &mut corrected);
            assert_eq!(s, Settings::default(), "input {bad}");
            assert_eq!(corrected, ["target", "true_peak_dbtp", "loudness_range"]);
        }
    }

    #[test]
    fn range_limits_are_inclusive() {
        for (lufs, true_peak, range) in [(-70.0, -9.0, 1.0), (-5.0, 0.0, 50.0)] {
            let original = Settings {
                target: Target::Custom(lufs),
                true_peak_dbtp: true_peak,
                loudness_range: range,
                ..Settings::default()
            };
            let mut s = original.clone();
            let mut corrected = Vec::new();
            sanitize(&mut s, &mut corrected);
            assert_eq!(s, original);
            assert!(corrected.is_empty());
        }
    }

    #[test]
    fn default_location_is_a_per_user_settings_file() {
        let path = SettingsStore::at_default_location()
            .path
            .expect("the test environment has a home directory");
        assert!(path.is_absolute());
        assert!(path.ends_with(Path::new(FILE_NAME)));
        assert!(path.to_string_lossy().contains("loudnorm"));
    }

    #[test]
    fn store_without_a_home_directory_loads_defaults_and_refuses_to_save() {
        let store = SettingsStore { path: None };
        assert_eq!(store.load(), defaults_with(LoadWarning::Unreadable));
        let error = store.save(&Settings::default()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn module_doc_example_matches_the_defaults() {
        let source = include_str!("settings.rs");
        let example: String = source
            .lines()
            .skip_while(|line| *line != "//! ```json")
            .skip(1)
            .take_while(|line| *line != "//! ```")
            .map(|line| line.trim_start_matches("//!"))
            .collect();
        let documented: Value = serde_json::from_str(&example).unwrap();
        assert_eq!(
            documented,
            serde_json::to_value(Settings::default()).unwrap()
        );
    }
}
