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
//! | `save_location` | `"next_to_original"`, or `{"folder":"<absolute path>"}` with no NUL character |
//! | `naming` | `{"suffix":"<text>"}`, or `"overwrite_original"`. See below for valid suffixes |
//! | `on_conflict` | `"rename_with_counter"`, `"overwrite"`, `"skip"` |
//! | `output_format` | `"same_as_input"`, `"lossless"` |
//! | `start_on_drop`, `notify_on_complete`, `defaults_note_dismissed` | `true` or `false` |
//!
//! A suffix has at most 64 characters (Unicode scalar values) and is not empty
//! or only whitespace. It has no control characters, no bidirectional embedding,
//! override or isolate controls (U+202A…U+202E, U+2066…U+2069), and none of
//! `/ \ : * ? " < > |`. It does not end with a space or a dot, so it is never
//! `.` or `..`.
//!
//! # Validation
//!
//! [`Settings::sanitized`] applies these rules. [`SettingsStore::load`] uses it,
//! and **callers must use it on changed settings before
//! [`SettingsStore::save`]**.
//!
//! # Loading rules
//!
//! Each field is read on its own. A missing field takes its default silently. A
//! wrong-typed or invalid field takes its default, and an out-of-range number is
//! clamped; both are reported in [`LoadWarning::ValuesCorrected`]. Unknown keys
//! are ignored, including those inside `target`, `naming` and `save_location`.
//!
//! A `version` that is not a positive integer (one that fits in 64 bits) is
//! treated as the current version and reported as corrected. A file with a newer
//! version is loaded the same way as any other, after being copied to
//! `settings.v<N>-backup.json`, because the next save drops whatever this build
//! does not understand.
//!
//! A file that is not a JSON object, or is larger than 1 MiB, is renamed to
//! `settings.corrupt-<unix-seconds>.json` (with `-<counter>` added if needed).
//! The newest five such backups are kept.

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
const MAX_SUFFIX_CHARS: usize = 64;
/// The qualifier, organization and application name that locate the
/// per-user directories (decision D-11), for `directories::ProjectDirs`.
pub const PROJECT_ID: [&str; 3] = ["io.github", "danshtu", "loudnorm"];
const FILE_NAME: &str = "settings.json";
const CORRUPT_PREFIX: &str = "settings.corrupt-";
const MAX_CORRUPT_BACKUPS: usize = 5;
/// A real settings file is well under 1 KiB. The cap stops a bogus huge file
/// from exhausting memory at launch.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const NO_CONFIG_DIR: &str = "no per-user config directory is available";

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

impl Settings {
    /// Brings every value into its allowed range and returns the result with
    /// the JSON key names of the fields that changed.
    ///
    /// Numbers are clamped. A non-finite number, an invalid suffix or an
    /// invalid folder reverts to its default, and `version` is set to
    /// [`SCHEMA_VERSION`]. A folder that does not exist is kept.
    ///
    /// Call this on changed settings before [`SettingsStore::save`], which does
    /// not validate them.
    #[must_use]
    pub fn sanitized(mut self) -> (Self, Vec<&'static str>) {
        let mut corrected = Vec::new();
        sanitize(&mut self, &mut corrected);
        (self, corrected)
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
#[serde(rename_all = "snake_case", try_from = "Value")]
pub enum SaveLocation {
    #[default]
    NextToOriginal,
    /// A fixed folder, as an absolute path.
    Folder(PathBuf),
}

// Written by hand because a derived enum rejects an object with extra keys,
// and a newer version of the app may add some.
impl TryFrom<Value> for SaveLocation {
    type Error = &'static str;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::String(name) if name == "next_to_original" => Ok(Self::NextToOriginal),
            Value::Object(mut map) => match map.remove("folder") {
                Some(Value::String(path)) => Ok(Self::Folder(path.into())),
                _ => Err("expected a string `folder`"),
            },
            _ => Err("expected \"next_to_original\" or {\"folder\": ...}"),
        }
    }
}

/// How output files are named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "Value")]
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

impl TryFrom<Value> for Naming {
    type Error = &'static str;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::String(name) if name == "overwrite_original" => Ok(Self::OverwriteOriginal),
            Value::Object(mut map) => match map.remove("suffix") {
                Some(Value::String(suffix)) => Ok(Self::Suffix(suffix)),
                _ => Err("expected a string `suffix`"),
            },
            _ => Err("expected \"overwrite_original\" or {\"suffix\": ...}"),
        }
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
///
/// The `Display` text is plain language. The `error` and `backup` fields are
/// detail for the log.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadWarning {
    /// The file was not a JSON object, or was too large to be a settings file.
    #[error("the settings file was damaged, so default settings are in use")]
    Corrupt {
        /// Where the file was moved, or `None` if it could not be renamed.
        backup: Option<PathBuf>,
        error: String,
    },
    /// The file exists, or may exist, but could not be read.
    #[error("the settings file could not be read, so default settings are in use")]
    Unreadable { error: String },
    /// These fields (JSON key names) were clamped or reset to their defaults.
    #[error("some settings were invalid and have been corrected: {}", .0.join(", "))]
    ValuesCorrected(Vec<&'static str>),
    /// The file was written with a newer schema version.
    #[error("the settings file is from a newer version of the app (schema version {version})")]
    NewerVersion {
        version: u64,
        /// The copy of the file, or `None` if it could not be written.
        backup: Option<PathBuf>,
    },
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
        let [qualifier, organization, application] = PROJECT_ID;
        let path = directories::ProjectDirs::from(qualifier, organization, application)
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
    /// This can write to the config directory, on a best-effort basis: a
    /// damaged file is renamed and a file from a newer version is copied, so
    /// that a later save does not destroy either.
    pub fn load(&self) -> LoadOutcome {
        let Some(path) = &self.path else {
            return defaults_with(LoadWarning::Unreadable {
                error: NO_CONFIG_DIR.to_owned(),
            });
        };
        let bytes = match read_settings_file(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return LoadOutcome {
                    settings: Settings::default(),
                    warnings: Vec::new(),
                };
            }
            Err(error) => {
                return defaults_with(LoadWarning::Unreadable {
                    error: error.to_string(),
                });
            }
        };
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return corrupt(path, "the file is larger than 1 MiB".to_owned());
        }
        // Some Windows editors prepend a byte order mark, which is not JSON.
        let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        match serde_json::from_slice::<Map<String, Value>>(json) {
            Ok(map) => from_map(map, |version| back_up_newer(path, version, &bytes)),
            Err(error) => corrupt(path, error.to_string()),
        }
    }

    /// Saves the settings, creating the config directory if needed.
    ///
    /// This does not validate: **call [`Settings::sanitized`] first.** The one
    /// exception is a folder path that is not valid Unicode, which JSON cannot
    /// hold. It is saved as `next_to_original`, as `sanitized` would make it.
    ///
    /// The data goes to a temporary file in the same directory, is synced, and
    /// is then renamed over the old file. A crash leaves either the old file or
    /// the new one. The file is always labelled with [`SCHEMA_VERSION`],
    /// whatever `settings.version` holds.
    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        let path = self
            .path
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, NO_CONFIG_DIR))?;
        let mut current = Settings {
            version: SCHEMA_VERSION,
            ..settings.clone()
        };
        if matches!(&current.save_location, SaveLocation::Folder(folder) if folder.to_str().is_none())
        {
            current.save_location = SaveLocation::NextToOriginal;
        }
        let mut json = serde_json::to_vec_pretty(&current)?;
        json.push(b'\n');
        write_atomically(path, &json)
    }
}

fn defaults_with(warning: LoadWarning) -> LoadOutcome {
    LoadOutcome {
        settings: Settings::default(),
        warnings: vec![warning],
    }
}

/// Sets a damaged file aside and returns the defaults.
fn corrupt(path: &Path, error: String) -> LoadOutcome {
    let backup = set_aside(path);
    defaults_with(LoadWarning::Corrupt { backup, error })
}

/// Reads at most one byte more than [`MAX_FILE_BYTES`], so the caller can tell
/// that a file is too large.
fn read_settings_file(path: &Path) -> io::Result<Vec<u8>> {
    // Checked before opening: opening a FIFO would block the launch forever.
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::other("settings path is not a regular file"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Replaces `path` with `bytes` so that a reader sees the old or new content,
/// never part of either.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = parent_dir(path);
    fs::create_dir_all(dir)?;
    // Dropping the temporary file on any early return deletes it.
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    sync_dir(dir);
    Ok(())
}

/// On Unix a rename is only durable once the directory holding it is synced;
/// without this, a power loss could bring back the old file. Best effort,
/// because the new file is already in place and some filesystems refuse.
#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(handle) = fs::File::open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

/// Copies a file from a newer version of the app. Best effort. An earlier copy
/// of the same version is replaced, so the copy matches what a save would lose.
fn back_up_newer(path: &Path, version: u64, bytes: &[u8]) -> Option<PathBuf> {
    let backup = path.with_file_name(format!("settings.v{version}-backup.json"));
    write_atomically(&backup, bytes).ok()?;
    Some(backup)
}

/// The age order of a corrupt-file backup, as (seconds, counter). `None` for
/// any name this module does not generate.
fn backup_order(name: &str) -> Option<(u64, u64)> {
    let stem = name.strip_prefix(CORRUPT_PREFIX)?.strip_suffix(".json")?;
    let (seconds, counter) = stem.split_once('-').unwrap_or((stem, "0"));
    let number = |text: &str| {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    Some((number(seconds)?, number(counter)?))
}

fn corrupt_backups(dir: &Path) -> Vec<((u64, u64), PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
        .filter_map(|entry| {
            let order = backup_order(entry.file_name().to_str()?)?;
            Some((order, entry.path()))
        })
        .collect()
}

/// Renames a corrupt file out of the way and prunes old backups. Best effort:
/// returns `None` if the file could not be renamed.
fn set_aside(path: &Path) -> Option<PathBuf> {
    let dir = parent_dir(path);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    // Count up from the highest counter already used this second. Reusing a
    // pruned name would make the new backup look like the oldest.
    let mut counter = corrupt_backups(dir)
        .into_iter()
        .filter(|((seconds, _), _)| *seconds == now)
        .map(|((_, counter), _)| u128::from(counter) + 1)
        .max()
        .unwrap_or(0);
    let backup = loop {
        let name = match counter {
            0 => format!("{CORRUPT_PREFIX}{now}.json"),
            _ => format!("{CORRUPT_PREFIX}{now}-{counter}.json"),
        };
        let candidate = path.with_file_name(name);
        // Never rename over an earlier backup.
        if candidate.symlink_metadata().is_err() {
            break candidate;
        }
        counter += 1;
    };
    fs::rename(path, &backup).ok()?;
    prune_corrupt_backups(dir, &backup);
    Some(backup)
}

/// Keeps the newest [`MAX_CORRUPT_BACKUPS`] backups. `latest` is always one of
/// them, even if the clock has gone backwards since the others were made.
fn prune_corrupt_backups(dir: &Path, latest: &Path) {
    let mut others = corrupt_backups(dir);
    others.retain(|(_, path)| path.file_name() != latest.file_name());
    others.sort_by(|(a, _), (b, _)| b.cmp(a));
    for (_, path) in others.into_iter().skip(MAX_CORRUPT_BACKUPS - 1) {
        let _ = fs::remove_file(path);
    }
}

/// Builds settings field by field, so one bad value cannot discard the others.
/// `back_up` is called if the file is from a newer version.
fn from_map(
    mut map: Map<String, Value>,
    back_up: impl FnOnce(u64) -> Option<PathBuf>,
) -> LoadOutcome {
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

    // `s.version` stays at SCHEMA_VERSION: it describes what we hold and save.
    let mut s = Settings::default();
    let mut corrected = Vec::new();
    let mut warnings = Vec::new();
    if let Some(value) = map.remove("version") {
        match value.as_u64() {
            Some(version) if version > u64::from(SCHEMA_VERSION) => {
                let backup = back_up(version);
                warnings.push(LoadWarning::NewerVersion { version, backup });
            }
            Some(1..) => {}
            _ => corrected.push("version"),
        }
    }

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
    let (settings, out_of_bounds) = s.sanitized();
    corrected.extend(out_of_bounds);

    if !corrected.is_empty() {
        warnings.push(LoadWarning::ValuesCorrected(corrected));
    }
    LoadOutcome { settings, warnings }
}

/// Brings every value into its allowed range, recording the fields it changed.
fn sanitize(s: &mut Settings, corrected: &mut Vec<&'static str>) {
    let defaults = Settings::default();

    if s.version != SCHEMA_VERSION {
        s.version = SCHEMA_VERSION;
        corrected.push("version");
    }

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

    // A missing folder is kept: the pipeline reports it when it tries to write
    // there.
    if matches!(&s.save_location, SaveLocation::Folder(path) if !is_valid_folder(path)) {
        s.save_location = defaults.save_location;
        corrected.push("save_location");
    }
}

/// An empty path counts as relative.
fn is_valid_folder(path: &Path) -> bool {
    path.is_absolute() && path.to_str().is_some_and(|text| !text.contains('\0'))
}

/// The pipeline builds file names from the suffix.
fn is_valid_suffix(suffix: &str) -> bool {
    // Windows drops trailing dots and spaces from file names. This also rules
    // out `.` and `..`.
    !suffix.trim().is_empty()
        && !suffix.ends_with(['.', ' '])
        && suffix.chars().count() <= MAX_SUFFIX_CHARS
        && !suffix
            .chars()
            .any(|c| c.is_control() || is_bidi_control(c) || FORBIDDEN_SUFFIX_CHARS.contains(&c))
}

/// Characters that can make a file name display in a misleading order.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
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
    fn backup_order_only_accepts_generated_names() {
        assert_eq!(backup_order("settings.corrupt-17.json"), Some((17, 0)));
        assert_eq!(backup_order("settings.corrupt-17-12.json"), Some((17, 12)));
        for name in [
            "settings.json",
            "settings.corrupt-.json",
            "settings.corrupt-keep.json",
            "settings.corrupt-17-.json",
            "settings.corrupt-17-old.json",
            "settings.corrupt-+17.json",
            "settings.corrupt-17.json.bak",
            "settings.v2-backup.json",
        ] {
            assert_eq!(backup_order(name), None, "{name}");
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
    fn default_location_uses_the_project_identity() {
        // Linux ignores the qualifier and organization when building the path,
        // so the constants are pinned as well as the path.
        assert_eq!(PROJECT_ID, ["io.github", "danshtu", "loudnorm"]);
        let expected = directories::ProjectDirs::from("io.github", "danshtu", "loudnorm")
            .expect("the test environment has a home directory")
            .config_dir()
            .join("settings.json");
        assert!(expected.is_absolute());
        assert_eq!(SettingsStore::at_default_location().path, Some(expected));
    }

    #[test]
    fn store_without_a_home_directory_loads_defaults_and_refuses_to_save() {
        let store = SettingsStore { path: None };
        assert_eq!(
            store.load(),
            defaults_with(LoadWarning::Unreadable {
                error: NO_CONFIG_DIR.to_owned()
            })
        );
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
