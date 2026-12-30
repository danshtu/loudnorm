//! Loudnorm Live's own application settings (`02` §4.6, `03` §2, D-16..D-20, D-61).
//!
//! Stored separately from the batch app under `io.github.danshtu.loudnorm-live`,
//! sanitized on load and before save, written atomically, with corrupt/newer-version
//! backups so settings are never lost silently.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::types::{OutputId, SetId};

/// Current Live settings schema version.
pub const SETTINGS_VERSION: u32 = 1;
/// Maximum accepted settings file size (1 MiB, D-18).
pub const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;

/// Allowed house-level presets in Settings (`02` §3).
pub const HOUSE_LEVEL_PRESETS: [f64; 4] = [-14.0, -16.0, -18.0, -23.0];

/// Lower-half launcher view mode (`02` §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Pads,
    List,
}

/// Computer- and room-level settings (never stored inside a set, `02` §4.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveSettings {
    pub version: u32,
    /// Target house loudness in LUFS (default −18.0, `02` §3).
    pub house_level_lufs: f64,
    /// True-peak ceiling in dBTP (default −1.0, `05` §5).
    pub peak_ceiling_db: f64,
    /// Crossfade duration in seconds when launching a new song (default 2.0, `02` §4.2).
    pub crossfade_secs: f64,
    /// Whether a newly launched song fades in over `crossfade_secs` (default `false`, D-59).
    pub fade_in_on_launch: bool,
    /// Fade-out button/Esc duration in seconds (default 3.0, `02` §4.4).
    pub fade_out_secs: f64,
    /// When adding audio to a set: copy into set (`true`, default) or leave in place (`false`).
    pub copy_audio_into_set: bool,
    /// Stable device ID for the main output (`cpal::DeviceId`).
    pub main_output: Option<OutputId>,
    /// Stable device ID for the preview output (must differ from `main_output`).
    pub preview_output: Option<OutputId>,
    /// Last opened set ID restored on launch.
    pub last_set_id: Option<SetId>,
    /// Pads or List view.
    pub view_mode: ViewMode,
}

impl Default for LiveSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            house_level_lufs: -18.0,
            peak_ceiling_db: -1.0,
            crossfade_secs: 2.0,
            fade_in_on_launch: false,
            fade_out_secs: 3.0,
            copy_audio_into_set: true,
            main_output: None,
            preview_output: None,
            last_set_id: None,
            view_mode: ViewMode::Pads,
        }
    }
}

impl LiveSettings {
    /// Clamps and validates every field in one place (D-16).
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.version = SETTINGS_VERSION;
        if !self.house_level_lufs.is_finite() {
            self.house_level_lufs = -18.0;
        }
        self.house_level_lufs = self.house_level_lufs.clamp(-30.0, -5.0);

        if !self.peak_ceiling_db.is_finite() {
            self.peak_ceiling_db = -1.0;
        }
        self.peak_ceiling_db = self.peak_ceiling_db.clamp(-9.0, 0.0);

        if !self.crossfade_secs.is_finite() {
            self.crossfade_secs = 2.0;
        }
        self.crossfade_secs = self.crossfade_secs.clamp(0.0, 15.0);

        if !self.fade_out_secs.is_finite() {
            self.fade_out_secs = 3.0;
        }
        self.fade_out_secs = self.fade_out_secs.clamp(0.1, 30.0);

        if self.main_output.is_some() && self.main_output == self.preview_output {
            self.preview_output = None;
        }
        self
    }
}

/// Warning returned if loading settings had to recover from corruption or a newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsWarning {
    Corrupt {
        backup: Option<PathBuf>,
        detail: String,
    },
    NewerVersion {
        version: u32,
        backup: Option<PathBuf>,
    },
}

/// Loads settings from `path`, sanitizing them and backing up corrupt or newer-version files.
pub fn load_settings(path: &Path) -> (LiveSettings, Option<SettingsWarning>) {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return (LiveSettings::default(), None),
    };
    if !meta.is_file() || meta.len() > MAX_SETTINGS_BYTES {
        let backup = backup_file(path, "corrupt");
        return (
            LiveSettings::default(),
            Some(SettingsWarning::Corrupt {
                backup,
                detail: "settings file oversized or not a regular file".into(),
            }),
        );
    }
    let raw = match fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            return (
                LiveSettings::default(),
                Some(SettingsWarning::Corrupt {
                    backup: None,
                    detail: e.to_string(),
                }),
            );
        }
    };
    let slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);

    let mut warning = None;
    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(slice)
        && let Some(v) = val.get("version").and_then(|v| v.as_u64())
        && v > u64::from(SETTINGS_VERSION)
    {
        let backup = backup_file(path, &format!("v{v}-backup"));
        warning = Some(SettingsWarning::NewerVersion {
            version: v as u32,
            backup,
        });
    }

    match serde_json::from_slice::<LiveSettings>(slice) {
        Ok(s) => (s.sanitized(), warning),
        Err(e) => {
            let backup = backup_file(path, "corrupt");
            (
                LiveSettings::default(),
                Some(SettingsWarning::Corrupt {
                    backup,
                    detail: e.to_string(),
                }),
            )
        }
    }
}

/// Sanitizes and atomically writes `settings` to `path`.
pub fn save_settings(path: &Path, settings: &LiveSettings) -> io::Result<()> {
    let clean = settings.clone().sanitized();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(&clean).map_err(io::Error::other)?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Default Live settings path under `io.github.danshtu.loudnorm-live` (D-61).
#[must_use]
pub fn default_settings_path() -> PathBuf {
    if let Some(proj) = directories::ProjectDirs::from("io.github", "danshtu", "loudnorm-live") {
        return proj.config_dir().join("settings.json");
    }
    PathBuf::from("settings.json")
}

fn backup_file(path: &Path, tag: &str) -> Option<PathBuf> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let backup = path.with_file_name(format!("settings.{tag}-{secs}.json"));
    fs::copy(path, &backup).ok().map(|_| backup)
}
