//! Local decoded PCM cache on disk (`03` §3.1).
//!
//! Stores 48 kHz stereo 32-bit float PCM keyed by `(CACHE_FORMAT_VERSION, sha256)`,
//! alongside cached loudness metadata and waveform overview so re-importing a
//! known file is instant. Writes go to `.tmp` files and are renamed atomically
//! on commit; failed or cancelled writes delete their `.tmp` file on drop.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::types::{Analysis, PcmRef, Sha256};
use crate::waveform::Waveform;

/// Cache sample rate (Hz).
pub const PCM_SAMPLE_RATE: u32 = 48_000;
/// Cache channel count (stereo).
pub const PCM_CHANNELS: u16 = 2;
/// Cache format version; bumped if the PCM layout changes.
pub const CACHE_FORMAT_VERSION: u32 = 1;
/// Default maximum cache size: 10 GB (`03` §3.1).
pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedMeta {
    version: u32,
    frames: u64,
    integrated_lufs: f64,
    true_peak_dbtp: f64,
    damaged: bool,
    /// `true` once `damaged` was verified with the EOF tail-only filter.
    #[serde(default)]
    tail_checked: bool,
}

/// A complete cached entry returned on a cache hit.
#[derive(Debug, Clone)]
pub struct CachedEntry {
    pub analysis: Analysis,
    pub pcm: PcmRef,
    pub waveform: Waveform,
}

/// Errors returned by [`PcmCache`].
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("not enough disk space")]
    DiskFull,
    #[error("cache I/O error: {0}")]
    Io(#[from] io::Error),
}

impl CacheError {
    pub(crate) fn from_io(err: io::Error) -> Self {
        if is_disk_full(&err) {
            Self::DiskFull
        } else {
            Self::Io(err)
        }
    }
}

/// Returns `true` if `err` indicates the disk or filesystem is full.
#[must_use]
pub fn is_disk_full(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::StorageFull {
        return true;
    }
    match err.raw_os_error() {
        #[cfg(unix)]
        Some(28) => true, // ENOSPC
        #[cfg(windows)]
        Some(112) => true, // ERROR_DISK_FULL
        _ => false,
    }
}

/// Manages decoded PCM files, cached metadata, waveforms, LRU eviction, and protection.
pub struct PcmCache {
    dir: PathBuf,
    max_bytes: u64,
    protected: Mutex<HashSet<Sha256>>,
    /// Monotonic access sequence per entry so LRU ordering is exact even when
    /// filesystem mtimes share the same second.
    access_seq: Mutex<HashMap<Sha256, u64>>,
    next_seq: AtomicU64,
    tmp_counter: AtomicU64,
    /// Optional simulated write byte budget (for deterministic disk-full tests).
    simulated_write_limit: Option<u64>,
}

impl PcmCache {
    /// Opens or creates a cache in `dir` with the given byte limit.
    pub fn open(dir: impl Into<PathBuf>, max_bytes: u64) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            max_bytes,
            protected: Mutex::new(HashSet::new()),
            access_seq: Mutex::new(HashMap::new()),
            next_seq: AtomicU64::new(1),
            tmp_counter: AtomicU64::new(1),
            simulated_write_limit: None,
        })
    }

    /// Configures a simulated per-write byte cap to test disk-full handling deterministically.
    #[must_use]
    pub fn with_simulated_write_limit(mut self, max_write_bytes: u64) -> Self {
        self.simulated_write_limit = Some(max_write_bytes);
        self
    }

    /// Cache root directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Maximum total PCM bytes allowed before LRU eviction.
    #[must_use]
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Final path for the raw PCM file of `sha`.
    #[must_use]
    pub fn pcm_path(&self, sha: &Sha256) -> PathBuf {
        self.dir
            .join(format!("v{CACHE_FORMAT_VERSION}-{}.pcm", sha.to_hex()))
    }

    /// Final path for the analysis metadata sidecar of `sha`.
    #[must_use]
    pub fn meta_path(&self, sha: &Sha256) -> PathBuf {
        self.dir.join(format!(
            "v{CACHE_FORMAT_VERSION}-{}.meta.json",
            sha.to_hex()
        ))
    }

    /// Final path for the waveform sidecar of `sha`.
    #[must_use]
    pub fn wave_path(&self, sha: &Sha256) -> PathBuf {
        self.dir
            .join(format!("v{CACHE_FORMAT_VERSION}-{}.wave", sha.to_hex()))
    }

    /// Marks `sha` as protected so LRU eviction will never delete it.
    pub fn protect(&self, sha: Sha256) {
        if let Ok(mut g) = self.protected.lock() {
            g.insert(sha);
        }
    }

    /// Removes `sha` from the protected set.
    pub fn unprotect(&self, sha: &Sha256) {
        if let Ok(mut g) = self.protected.lock() {
            g.remove(sha);
        }
    }

    /// Replaces the entire protected set (open set, playing track, follower, preview).
    pub fn set_protected(&self, shas: impl IntoIterator<Item = Sha256>) {
        if let Ok(mut g) = self.protected.lock() {
            g.clear();
            g.extend(shas);
        }
    }

    /// Records a recent access for LRU ordering.
    fn touch(&self, sha: Sha256) {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut g) = self.access_seq.lock() {
            g.insert(sha, seq);
        }
    }

    /// Looks up a complete cached entry (`.pcm` + `.meta.json` + `.wave`).
    /// Returns `None` if any piece is missing or corrupt.
    pub fn get(&self, sha: &Sha256) -> Option<CachedEntry> {
        let pcm_path = self.pcm_path(sha);
        let meta_path = self.meta_path(sha);
        let wave_path = self.wave_path(sha);

        let pcm_len = fs::metadata(&pcm_path).ok()?.len();
        let meta_bytes = fs::read(&meta_path).ok()?;
        let meta: CachedMeta = serde_json::from_slice(&meta_bytes).ok()?;
        if meta.version != CACHE_FORMAT_VERSION {
            return None;
        }
        // Re-verify older `damaged: true` cache entries once under the EOF tail-only check;
        // clean cached tracks stay cached with zero rewrites.
        if meta.damaged && !meta.tail_checked {
            return None;
        }
        let expected_bytes = meta.frames.checked_mul(u64::from(PCM_CHANNELS) * 4)?;
        if pcm_len != expected_bytes {
            return None;
        }
        let waveform = Waveform::load(&wave_path).ok()?;

        self.touch(*sha);
        Some(CachedEntry {
            analysis: Analysis {
                sha256: *sha,
                frames: meta.frames,
                integrated_lufs: meta.integrated_lufs,
                true_peak_dbtp: meta.true_peak_dbtp,
                damaged: meta.damaged,
            },
            pcm: PcmRef {
                sha256: *sha,
                path: pcm_path,
                frames: meta.frames,
            },
            waveform,
        })
    }

    /// Starts an atomic streaming write for `sha`'s decoded PCM file.
    /// If dropped without calling [`CacheWriter::commit`], the temp file is deleted.
    pub fn begin_write(&self, sha: Sha256) -> Result<CacheWriter<'_>, CacheError> {
        fs::create_dir_all(&self.dir).map_err(CacheError::from_io)?;
        let n = self.tmp_counter.fetch_add(1, Ordering::Relaxed);
        let tmp_path = self.dir.join(format!(
            "v{CACHE_FORMAT_VERSION}-{}.{}.{n}.pcm.tmp",
            sha.to_hex(),
            std::process::id()
        ));
        let file = File::create(&tmp_path).map_err(CacheError::from_io)?;
        Ok(CacheWriter {
            cache: self,
            sha,
            tmp_path,
            writer: Some(BufWriter::with_capacity(256 * 1024, file)),
            bytes_written: 0,
            committed: false,
        })
    }

    /// Removes any leftover `*.tmp` files from an earlier crash or `kill -9`.
    pub fn sweep_orphans(&self) -> io::Result<usize> {
        let mut removed = 0usize;
        if !self.dir.exists() {
            return Ok(0);
        }
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("tmp")
                && fs::remove_file(&path).is_ok()
            {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Total bytes of committed `.pcm` files currently in the cache.
    pub fn total_bytes(&self) -> io::Result<u64> {
        let mut total = 0u64;
        if !self.dir.exists() {
            return Ok(0);
        }
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if parse_pcm_filename(&path).is_some()
                && let Ok(meta) = entry.metadata()
            {
                total += meta.len();
            }
        }
        Ok(total)
    }

    /// Evicts the least-recently-used unprotected entries until `total_bytes <= max_bytes`.
    pub fn evict_to_limit(&self) -> io::Result<usize> {
        if !self.dir.exists() {
            return Ok(0);
        }
        let protected = self.protected.lock().map(|g| g.clone()).unwrap_or_default();
        let seqs = self
            .access_seq
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        struct EntryInfo {
            sha: Sha256,
            bytes: u64,
            mtime: SystemTime,
            seq: u64,
            protected: bool,
        }

        let mut entries = Vec::new();
        let mut total = 0u64;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            let Some(sha) = parse_pcm_filename(&path) else {
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let bytes = meta.len();
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let seq = seqs.get(&sha).copied().unwrap_or(0);
            total += bytes;
            entries.push(EntryInfo {
                sha,
                bytes,
                mtime,
                seq,
                protected: protected.contains(&sha),
            });
        }

        if total <= self.max_bytes {
            return Ok(0);
        }

        // Oldest first: prefer in-memory seq when present, tie-break by mtime.
        entries.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.mtime.cmp(&b.mtime)));

        let mut evicted = 0usize;
        for e in entries {
            if total <= self.max_bytes {
                break;
            }
            if e.protected {
                continue;
            }
            let _ = fs::remove_file(self.pcm_path(&e.sha));
            let _ = fs::remove_file(self.meta_path(&e.sha));
            let _ = fs::remove_file(self.wave_path(&e.sha));
            total = total.saturating_sub(e.bytes);
            evicted += 1;
        }
        Ok(evicted)
    }
}

/// Streaming atomic writer for one PCM cache entry.
pub struct CacheWriter<'a> {
    cache: &'a PcmCache,
    sha: Sha256,
    tmp_path: PathBuf,
    writer: Option<BufWriter<File>>,
    bytes_written: u64,
    committed: bool,
}

impl CacheWriter<'_> {
    /// Appends raw 48 kHz stereo f32le PCM bytes to the temp file.
    pub fn write_all(&mut self, bytes: &[u8]) -> Result<(), CacheError> {
        if let Some(limit) = self.cache.simulated_write_limit
            && self.bytes_written.saturating_add(bytes.len() as u64) > limit
        {
            return Err(CacheError::DiskFull);
        }
        let w = self.writer.as_mut().expect("CacheWriter used after commit");
        w.write_all(bytes).map_err(CacheError::from_io)?;
        self.bytes_written += bytes.len() as u64;
        Ok(())
    }

    /// Flushes and atomically commits the `.pcm`, `.wave`, and `.meta.json` files,
    /// then evicts old unprotected entries if the cache exceeds its limit.
    pub fn commit(
        mut self,
        analysis: &Analysis,
        waveform: &Waveform,
    ) -> Result<PcmRef, CacheError> {
        if let Some(mut w) = self.writer.take() {
            w.flush().map_err(CacheError::from_io)?;
        }

        let pcm_path = self.cache.pcm_path(&self.sha);
        let wave_path = self.cache.wave_path(&self.sha);
        let meta_path = self.cache.meta_path(&self.sha);

        // Save waveform and metadata atomically before exposing the final PCM file.
        waveform.save_atomic(&wave_path).map_err(|e| match e {
            crate::waveform::WaveformError::Io(io_err) => CacheError::from_io(io_err),
            other => CacheError::Io(io::Error::other(other)),
        })?;

        let meta = CachedMeta {
            version: CACHE_FORMAT_VERSION,
            frames: analysis.frames,
            integrated_lufs: analysis.integrated_lufs,
            true_peak_dbtp: analysis.true_peak_dbtp,
            damaged: analysis.damaged,
            tail_checked: true,
        };
        let meta_bytes =
            serde_json::to_vec(&meta).map_err(|e| CacheError::Io(io::Error::other(e)))?;
        let meta_tmp = self.cache.dir.join(format!(
            "v{CACHE_FORMAT_VERSION}-{}.{}.meta.tmp",
            self.sha.to_hex(),
            std::process::id()
        ));
        if let Err(e) =
            fs::write(&meta_tmp, &meta_bytes).and_then(|()| fs::rename(&meta_tmp, &meta_path))
        {
            let _ = fs::remove_file(&meta_tmp);
            let _ = fs::remove_file(&wave_path);
            return Err(CacheError::from_io(e));
        }

        if let Err(e) = fs::rename(&self.tmp_path, &pcm_path) {
            let _ = fs::remove_file(&meta_path);
            let _ = fs::remove_file(&wave_path);
            return Err(CacheError::from_io(e));
        }

        self.committed = true;
        self.cache.touch(self.sha);
        let _ = self.cache.evict_to_limit();

        Ok(PcmRef {
            sha256: self.sha,
            path: pcm_path,
            frames: analysis.frames,
        })
    }
}

impl Drop for CacheWriter<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.writer.take();
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}

fn parse_pcm_filename(path: &Path) -> Option<Sha256> {
    let name = path.file_name()?.to_str()?;
    let prefix = format!("v{CACHE_FORMAT_VERSION}-");
    let rest = name.strip_prefix(&prefix)?;
    let hex = rest.strip_suffix(".pcm")?;
    Sha256::from_hex(hex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::waveform::BLOCK_FRAMES;

    fn dummy_sha(byte: u8) -> Sha256 {
        Sha256([byte; 32])
    }

    fn write_entry(cache: &PcmCache, byte: u8, frames: u64) -> PcmRef {
        let sha = dummy_sha(byte);
        let mut w = cache.begin_write(sha).unwrap();
        let bytes = vec![0u8; (frames as usize) * 8];
        w.write_all(&bytes).unwrap();
        let analysis = Analysis {
            sha256: sha,
            frames,
            integrated_lufs: -18.0,
            true_peak_dbtp: -2.0,
            damaged: false,
        };
        let wf = Waveform {
            sample_rate: PCM_SAMPLE_RATE,
            block_frames: BLOCK_FRAMES as u32,
            total_frames: frames,
            buckets: vec![],
        };
        w.commit(&analysis, &wf).unwrap()
    }

    #[test]
    fn evicts_oldest_unprotected_and_never_deletes_protected() {
        let dir = tempfile::tempdir().unwrap();
        // Limit to 2 entries (each 100 frames = 800 bytes => 1600 bytes max).
        let cache = PcmCache::open(dir.path(), 1600).unwrap();

        write_entry(&cache, 1, 100);
        cache.protect(dummy_sha(1));
        write_entry(&cache, 2, 100);
        // Adding a 3rd entry pushes total to 2400 > 1600: entry 1 is oldest
        // but protected, so entry 2 must be evicted instead!
        write_entry(&cache, 3, 100);

        assert!(cache.get(&dummy_sha(1)).is_some(), "protected entry kept");
        assert!(
            cache.get(&dummy_sha(2)).is_none(),
            "oldest unprotected evicted"
        );
        assert!(cache.get(&dummy_sha(3)).is_some(), "newest entry kept");
        assert!(cache.total_bytes().unwrap() <= 1600);
    }

    #[test]
    fn dropped_writer_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PcmCache::open(dir.path(), 10_000).unwrap();
        {
            let mut w = cache.begin_write(dummy_sha(7)).unwrap();
            w.write_all(&[1u8; 64]).unwrap();
        }
        assert_eq!(cache.total_bytes().unwrap(), 0);
        let leftovers: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn simulated_disk_full_leaves_cache_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PcmCache::open(dir.path(), 100_000)
            .unwrap()
            .with_simulated_write_limit(100);
        let mut w = cache.begin_write(dummy_sha(9)).unwrap();
        assert!(matches!(
            w.write_all(&[0u8; 200]),
            Err(CacheError::DiskFull)
        ));
        drop(w);
        assert_eq!(cache.total_bytes().unwrap(), 0);
        let leftovers: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert!(leftovers.is_empty());
    }
}
