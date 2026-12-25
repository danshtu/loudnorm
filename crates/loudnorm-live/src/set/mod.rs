//! Set folder storage (`02` §4.5, `03` §5, `05` §2 L4):
//! `~/Music/Loudnorm Live/<Name>.loudnormset/` containing `set.json`, `Audio/`,
//! and `Waveforms/`.
//!
//! Guarantees:
//! - Atomic `set.json` writes (temp file + `sync_all` + rename, survives `kill -9`).
//! - Copy-on-write APFS clones on macOS when copying audio or duplicating sets.
//! - Damaged `set.json` is backed up and tracks are rebuilt from `Audio/`.
//! - Newer-version sets (`version > 1`) open read-only and are never overwritten.
//! - External changes on disk (cloud sync) keep both versions.
//! - `open_from_disk` copies external sets into the local sets root without
//!   overwriting existing sets.

pub mod clone;

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256 as Sha256Hasher};

use crate::set::clone::{CopyKind, copy_or_clone};
use crate::types::{Color, SetDocument, SetId, Sha256, Track, TrackId, TrackSource};

/// Current `set.json` schema version.
pub const CURRENT_SET_VERSION: u32 = 1;
/// Folder extension for sets (macOS treats `.loudnormset` packages as one file).
pub const SET_EXTENSION: &str = "loudnormset";
/// Subfolder inside a set holding copied audio files.
pub const AUDIO_DIR: &str = "Audio";
/// Subfolder inside a set holding `<track_id>.wave` files.
pub const WAVEFORMS_DIR: &str = "Waveforms";
/// JSON manifest filename inside a set folder.
pub const SET_MANIFEST: &str = "set.json";

const SUPPORTED_AUDIO_EXTS: &[&str] = &[
    "mp3", "wav", "aiff", "aif", "flac", "m4a", "aac", "ogg", "opus", "wma",
];

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

/// Errors returned by set storage operations.
#[derive(Debug, thiserror::Error)]
pub enum SetError {
    #[error("set is read-only (created by a newer version: v{0})")]
    ReadOnlyNewerVersion(u32),
    #[error("not a valid set folder: {0}")]
    InvalidFolder(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Non-fatal warnings produced when opening a set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenWarning {
    /// Set was written by a newer app version and opened read-only.
    NewerVersionReadOnly { version: u32 },
    /// `set.json` was corrupt, moved aside to `backup`, and rebuilt from `Audio/`.
    RebuiltFromAudio { backup: PathBuf },
}

/// Result of saving a set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    /// Saved cleanly.
    Saved,
    /// `set.json` changed externally since it was loaded; the external version was
    /// preserved at `conflict_backup` before writing our changes.
    SavedWithConflictBackup { conflict_backup: PathBuf },
}

/// A set loaded into memory alongside its folder path and disk state.
#[derive(Debug, Clone)]
pub struct LoadedSet {
    pub folder: PathBuf,
    pub doc: SetDocument,
    pub read_only: bool,
    pub warning: Option<OpenWarning>,
    /// SHA-256 of `set.json` bytes as last read/written by us (for external conflict detection).
    last_disk_hash: Option<[u8; 32]>,
}

/// Summary of a set for the set switcher menu (`02` §4.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetSummary {
    pub id: SetId,
    pub name: String,
    pub folder: PathBuf,
    pub edited: String,
    pub track_count: usize,
    pub total_duration_ms: u64,
    pub missing_count: usize,
    pub linked_count: usize,
    pub read_only: bool,
}

/// Default sets folder: `~/Music/Loudnorm Live` (`02` §4.5, D-61).
#[must_use]
pub fn default_sets_root() -> PathBuf {
    if let Some(ud) = directories::UserDirs::new() {
        if let Some(audio) = ud.audio_dir() {
            return audio.join("Loudnorm Live");
        }
        return ud.home_dir().join("Music").join("Loudnorm Live");
    }
    PathBuf::from("Loudnorm Live")
}

/// Generates a unique ID string (timestamp + pid + monotonic counter).
#[must_use]
pub fn new_unique_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{nanos:x}-{:x}-{seq:x}", std::process::id())
}

/// Formats the current UTC time as an RFC 3339 string (`YYYY-MM-DDTHH:MM:SSZ`).
#[must_use]
pub fn now_utc_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_utc(secs)
}

/// Sanitizes a human set name into a safe cross-platform folder stem (D-19 rules).
#[must_use]
pub fn sanitize_folder_stem(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_control()
            || matches!(
                ch,
                '/' | '\\'
                    | ':'
                    | '*'
                    | '?'
                    | '"'
                    | '<'
                    | '>'
                    | '|'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
            )
        {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_end_matches(['.', ' ']);
    let truncated: String = trimmed.chars().take(64).collect();
    let final_stem = truncated.trim().trim_end_matches(['.', ' ']);
    if final_stem.is_empty() || final_stem == "." || final_stem == ".." {
        "Untitled".to_owned()
    } else {
        final_stem.to_owned()
    }
}

/// Allocates a non-colliding `<stem>[ (N)].loudnormset` folder path inside `root`.
#[must_use]
pub fn unique_set_folder(root: &Path, name: &str) -> PathBuf {
    let stem = sanitize_folder_stem(name);
    let base = root.join(format!("{stem}.{SET_EXTENSION}"));
    if !base.exists() {
        return base;
    }
    for n in 2..=10_000 {
        let cand = root.join(format!("{stem} ({n}).{SET_EXTENSION}"));
        if !cand.exists() {
            return cand;
        }
    }
    root.join(format!("{stem}-{}.{SET_EXTENSION}", new_unique_id("s")))
}

/// Allocates a non-colliding filename inside `Audio/` for a copied track.
#[must_use]
pub fn unique_audio_filename(audio_dir: &Path, original_name: &str) -> String {
    let p = Path::new(original_name);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_folder_stem)
        .unwrap_or_else(|| "Track".to_owned());
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let make = |s: &str| match ext {
        Some(e) => format!("{s}.{e}"),
        None => s.to_owned(),
    };

    let first = make(&stem);
    if !audio_dir.join(&first).exists() {
        return first;
    }
    for n in 2..=10_000 {
        let cand = make(&format!("{stem} ({n})"));
        if !audio_dir.join(&cand).exists() {
            return cand;
        }
    }
    make(&format!("{stem}-{}", new_unique_id("a")))
}

/// Creates a new empty set in `root`.
pub fn create_set(root: &Path, name: &str) -> Result<LoadedSet, SetError> {
    fs::create_dir_all(root)?;
    let folder = unique_set_folder(root, name);
    fs::create_dir_all(folder.join(AUDIO_DIR))?;
    fs::create_dir_all(folder.join(WAVEFORMS_DIR))?;

    let doc = SetDocument {
        version: CURRENT_SET_VERSION,
        id: SetId(new_unique_id("set")),
        name: if name.trim().is_empty() {
            "Untitled".to_owned()
        } else {
            name.trim().to_owned()
        },
        edited: now_utc_rfc3339(),
        next: None,
        tracks: Vec::new(),
        extra: serde_json::Map::new(),
    };

    let mut loaded = LoadedSet {
        folder,
        doc,
        read_only: false,
        warning: None,
        last_disk_hash: None,
    };
    save_set(&mut loaded)?;
    Ok(loaded)
}

/// Opens an existing `.loudnormset` folder.
///
/// - Newer schema version -> opens read-only with [`OpenWarning::NewerVersionReadOnly`].
/// - Damaged/missing `set.json` -> backs up damaged file and rebuilds tracks from `Audio/`.
pub fn open_set(folder: &Path) -> Result<LoadedSet, SetError> {
    if !folder.is_dir() {
        return Err(SetError::InvalidFolder(folder.to_path_buf()));
    }
    let manifest_path = folder.join(SET_MANIFEST);
    let raw = match fs::read(&manifest_path) {
        Ok(b) => b,
        Err(_) => {
            return rebuild_from_audio(folder, None);
        }
    };

    let disk_hash = sha256_bytes(&raw);

    // Inspect schema version first so newer versions with unfamiliar shapes still open read-only.
    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw)
        && let Some(ver) = val.get("version").and_then(|v| v.as_u64())
        && ver > u64::from(CURRENT_SET_VERSION)
    {
        let doc = serde_json::from_value::<SetDocument>(val).unwrap_or_else(|_| SetDocument {
            version: ver as u32,
            id: SetId(new_unique_id("set")),
            name: folder_display_name(folder),
            edited: now_utc_rfc3339(),
            next: None,
            tracks: Vec::new(),
            extra: serde_json::Map::new(),
        });
        return Ok(LoadedSet {
            folder: folder.to_path_buf(),
            doc,
            read_only: true,
            warning: Some(OpenWarning::NewerVersionReadOnly {
                version: ver as u32,
            }),
            last_disk_hash: Some(disk_hash),
        });
    }

    match serde_json::from_slice::<SetDocument>(&raw) {
        Ok(doc) => Ok(LoadedSet {
            folder: folder.to_path_buf(),
            doc,
            read_only: false,
            warning: None,
            last_disk_hash: Some(disk_hash),
        }),
        Err(_) => {
            // Corrupt set.json: move aside and rebuild tracks from Audio/.
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let backup = folder.join(format!("set.corrupt-{secs}.json"));
            let _ = fs::rename(&manifest_path, &backup);
            rebuild_from_audio(folder, Some(backup))
        }
    }
}

fn rebuild_from_audio(folder: &Path, backup: Option<PathBuf>) -> Result<LoadedSet, SetError> {
    let audio_dir = folder.join(AUDIO_DIR);
    let mut files = Vec::new();
    if audio_dir.is_dir() {
        for entry in fs::read_dir(&audio_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() && is_supported_audio(&path) {
                files.push(path);
            }
        }
    }
    files.sort();

    let palette = [
        Color::Rose,
        Color::Amber,
        Color::Sage,
        Color::Teal,
        Color::Blue,
        Color::Indigo,
        Color::Plum,
    ];
    let tracks: Vec<Track> = files
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let file_name = p.file_name().unwrap_or_default().to_os_string();
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Track".into());
            Track {
                id: TrackId(new_unique_id("t")),
                name: stem,
                color: palette[i % palette.len()],
                continues: false,
                source: TrackSource::Copied(PathBuf::from(AUDIO_DIR).join(file_name)),
                sha256: None,
                duration_ms: None,
                loudness: None,
                extra: serde_json::Map::new(),
            }
        })
        .collect();

    let doc = SetDocument {
        version: CURRENT_SET_VERSION,
        id: SetId(new_unique_id("set")),
        name: folder_display_name(folder),
        edited: now_utc_rfc3339(),
        next: tracks.first().map(|t| t.id.clone()),
        tracks,
        extra: serde_json::Map::new(),
    };

    let mut loaded = LoadedSet {
        folder: folder.to_path_buf(),
        doc,
        read_only: false,
        warning: backup.map(|b| OpenWarning::RebuiltFromAudio { backup: b }),
        last_disk_hash: None,
    };
    save_set(&mut loaded)?;
    Ok(loaded)
}

/// Atomically saves `loaded.doc` to `<folder>/set.json` (temp file + `sync_all` + rename).
/// Refuses to overwrite a newer-version read-only set, and preserves an external conflict backup
/// if `set.json` changed on disk since we last read or wrote it.
pub fn save_set(loaded: &mut LoadedSet) -> Result<SaveOutcome, SetError> {
    if loaded.read_only {
        return Err(SetError::ReadOnlyNewerVersion(loaded.doc.version));
    }
    fs::create_dir_all(&loaded.folder)?;
    let manifest_path = loaded.folder.join(SET_MANIFEST);

    // External modification check (e.g. cloud sync).
    let mut conflict_backup = None;
    if let Some(expected_hash) = loaded.last_disk_hash
        && let Ok(current_disk) = fs::read(&manifest_path)
        && sha256_bytes(&current_disk) != expected_hash
    {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let backup = loaded.folder.join(format!("set.conflict-{secs}.json"));
        fs::write(&backup, &current_disk)?;
        conflict_backup = Some(backup);
    }

    loaded.doc.edited = now_utc_rfc3339();
    let bytes = serde_json::to_vec_pretty(&loaded.doc)?;

    let tmp_name = format!(
        "set.{}.{}.json.tmp",
        std::process::id(),
        ID_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let tmp_path = loaded.folder.join(tmp_name);
    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(SetError::Io(e));
    }
    if let Err(e) = fs::rename(&tmp_path, &manifest_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SetError::Io(e));
    }

    loaded.last_disk_hash = Some(sha256_bytes(&bytes));
    Ok(match conflict_backup {
        Some(backup) => SaveOutcome::SavedWithConflictBackup {
            conflict_backup: backup,
        },
        None => SaveOutcome::Saved,
    })
}

/// Adds an audio file to `loaded` according to `copy_into_set` (`02` §4.5).
/// When copying on APFS, creates a zero-extra-block clone.
pub fn add_audio_file(
    loaded: &LoadedSet,
    source_path: &Path,
    copy_into_set: bool,
) -> Result<(TrackSource, Option<CopyKind>), SetError> {
    if loaded.read_only {
        return Err(SetError::ReadOnlyNewerVersion(loaded.doc.version));
    }
    if !copy_into_set {
        return Ok((TrackSource::Linked(source_path.to_path_buf()), None));
    }
    let audio_dir = loaded.folder.join(AUDIO_DIR);
    fs::create_dir_all(&audio_dir)?;
    let orig_name = source_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Track.wav".to_owned());
    let dest_name = unique_audio_filename(&audio_dir, &orig_name);
    let dest_path = audio_dir.join(&dest_name);
    let kind = copy_or_clone(source_path, &dest_path)?;
    Ok((
        TrackSource::Copied(PathBuf::from(AUDIO_DIR).join(dest_name)),
        Some(kind),
    ))
}

/// Copies all existing linked audio files into `Audio/` inside the set and saves (`02` §4.5).
/// Returns the number of linked tracks copied in.
pub fn copy_linked_files_in(loaded: &mut LoadedSet) -> Result<usize, SetError> {
    if loaded.read_only {
        return Err(SetError::ReadOnlyNewerVersion(loaded.doc.version));
    }
    let mut copied = 0usize;
    let audio_dir = loaded.folder.join(AUDIO_DIR);
    fs::create_dir_all(&audio_dir)?;
    for track in &mut loaded.doc.tracks {
        if let TrackSource::Linked(ref src) = track.source
            && src.is_file()
        {
            let orig_name = src
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Track.wav".to_owned());
            let dest_name = unique_audio_filename(&audio_dir, &orig_name);
            let dest_path = audio_dir.join(&dest_name);
            copy_or_clone(src, &dest_path)?;
            track.source = TrackSource::Copied(PathBuf::from(AUDIO_DIR).join(dest_name));
            copied += 1;
        }
    }
    if copied > 0 {
        save_set(loaded)?;
    }
    Ok(copied)
}

/// Duplicates `source_folder` into `root` under a fresh [`SetId`] and `new_name`.
/// Audio and waveform files are cloned with APFS `clonefile` when on the same volume.
pub fn duplicate_set(
    source_folder: &Path,
    root: &Path,
    new_name: &str,
) -> Result<(LoadedSet, Vec<CopyKind>), SetError> {
    let source = open_set(source_folder)?;
    fs::create_dir_all(root)?;
    let dest_folder = unique_set_folder(root, new_name);
    let kinds = copy_set_tree(source_folder, &dest_folder)?;

    let mut doc = source.doc;
    doc.id = SetId(new_unique_id("set"));
    doc.name = new_name.trim().to_owned();
    doc.version = CURRENT_SET_VERSION;

    let mut loaded = LoadedSet {
        folder: dest_folder,
        doc,
        read_only: false,
        warning: None,
        last_disk_hash: None,
    };
    save_set(&mut loaded)?;
    Ok((loaded, kinds))
}

/// Renames a set in memory, on disk (`set.json`), and updates its `.loudnormset` folder name.
pub fn rename_set(loaded: &mut LoadedSet, new_name: &str) -> Result<(), SetError> {
    if loaded.read_only {
        return Err(SetError::ReadOnlyNewerVersion(loaded.doc.version));
    }
    let clean = new_name.trim();
    if clean.is_empty() {
        return Ok(());
    }
    loaded.doc.name = clean.to_owned();
    save_set(loaded)?;

    if let Some(parent) = loaded.folder.parent() {
        let target = unique_set_folder(parent, clean);
        if target != loaded.folder && fs::rename(&loaded.folder, &target).is_ok() {
            loaded.folder = target;
        }
    }
    Ok(())
}

/// Opens a set from an external location (e.g. USB stick, AirDrop, shared folder) by
/// copying it into `root` first without overwriting any existing set, then opening the copy.
pub fn open_from_disk(external_folder: &Path, root: &Path) -> Result<LoadedSet, SetError> {
    let ext = open_set(external_folder)?;
    fs::create_dir_all(root)?;
    let dest_folder = unique_set_folder(root, &ext.doc.name);
    let _ = copy_set_tree(external_folder, &dest_folder)?;
    open_set(&dest_folder)
}

/// Resolves a track's audio file path on disk relative to its set folder.
#[must_use]
pub fn resolve_track_path(set_folder: &Path, source: &TrackSource) -> PathBuf {
    match source {
        TrackSource::Copied(rel) => set_folder.join(rel),
        TrackSource::Linked(abs) => abs.clone(),
    }
}

/// Path to a track's saved waveform inside the set (`Waveforms/<id>.wave`).
#[must_use]
pub fn track_waveform_path(set_folder: &Path, track_id: &TrackId) -> PathBuf {
    set_folder
        .join(WAVEFORMS_DIR)
        .join(format!("{}.wave", sanitize_folder_stem(&track_id.0)))
}

/// Lists all `.loudnormset` folders in `root`, sorted newest-edited first.
pub fn list_sets(root: &Path) -> io::Result<Vec<SetSummary>> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir()
            || path.extension().and_then(|e| e.to_str()) != Some(SET_EXTENSION)
        {
            continue;
        }
        let Ok(loaded) = open_set(&path) else {
            continue;
        };
        let mut total_duration_ms = 0u64;
        let mut missing_count = 0usize;
        let mut linked_count = 0usize;
        for t in &loaded.doc.tracks {
            total_duration_ms += t.duration_ms.unwrap_or(0);
            if matches!(t.source, TrackSource::Linked(_)) {
                linked_count += 1;
            }
            if !resolve_track_path(&path, &t.source).is_file() {
                missing_count += 1;
            }
        }
        out.push(SetSummary {
            id: loaded.doc.id,
            name: loaded.doc.name,
            folder: path,
            edited: loaded.doc.edited,
            track_count: loaded.doc.tracks.len(),
            total_duration_ms,
            missing_count,
            linked_count,
            read_only: loaded.read_only,
        });
    }
    out.sort_by(|a, b| b.edited.cmp(&a.edited).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

fn copy_set_tree(src: &Path, dst: &Path) -> Result<Vec<CopyKind>, SetError> {
    fs::create_dir_all(dst.join(AUDIO_DIR))?;
    fs::create_dir_all(dst.join(WAVEFORMS_DIR))?;
    let mut kinds = Vec::new();
    for sub in [AUDIO_DIR, WAVEFORMS_DIR] {
        let src_sub = src.join(sub);
        let dst_sub = dst.join(sub);
        if src_sub.is_dir() {
            for entry in fs::read_dir(&src_sub)? {
                let entry = entry?;
                let p = entry.path();
                if p.is_file()
                    && let Some(name) = p.file_name()
                {
                    kinds.push(copy_or_clone(&p, &dst_sub.join(name))?);
                }
            }
        }
    }
    let src_manifest = src.join(SET_MANIFEST);
    if src_manifest.is_file() {
        kinds.push(copy_or_clone(&src_manifest, &dst.join(SET_MANIFEST))?);
    }
    Ok(kinds)
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256Hasher::new();
    h.update(bytes);
    h.finalize().into()
}

fn folder_display_name(folder: &Path) -> String {
    folder
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled".to_owned())
}

fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SUPPORTED_AUDIO_EXTS.contains(&ext.to_lowercase().as_str()))
}

fn format_unix_utc(secs: u64) -> String {
    // Civil date from Unix timestamp (Howard Hinnant algorithm).
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Helper to build a [`Sha256`] from raw bytes.
#[must_use]
pub fn hash_bytes(bytes: &[u8]) -> Sha256 {
    Sha256(sha256_bytes(bytes))
}
