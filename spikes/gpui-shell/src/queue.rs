//! Fake queue: rows that walk through every handoff §4.3 state on timers.
//!
//! No audio is touched. The model is plain data so it can be unit-tested
//! without a window; the view only calls `tick` and renders `rows`.

use std::ffi::OsStr;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Fake worker pool size (decision 4 caps the real one at 4).
pub const WORKERS: usize = 2;
/// How long a row stays in "Measuring".
pub const MEASURE_TIME: Duration = Duration::from_millis(1600);
/// How long a row takes to go from 0 to 100 % in "Normalizing".
pub const NORMALIZE_TIME: Duration = Duration::from_millis(3200);
/// How long a duplicate drop highlights the existing row.
pub const HIGHLIGHT_TIME: Duration = Duration::from_millis(1500);

/// D-05 drop-time allowlist.
const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "flac", "mp3", "m4a", "aac", "ogg", "oga", "opus", "aif", "aiff", "wma", "mka",
];

#[derive(Clone, Debug, PartialEq)]
pub enum RowState {
    Waiting,
    Measuring,
    Normalizing {
        percent: u8,
    },
    Done {
        before_lufs: f32,
        after_lufs: f32,
    },
    Failed {
        reason: &'static str,
        detail: String,
    },
    Cancelled,
}

impl RowState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Measuring | Self::Normalizing { .. })
    }

    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Waiting) || self.is_active()
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub id: u64,
    pub path: PathBuf,
    pub state: RowState,
    pub details_open: bool,
    /// Remaining highlight time after a duplicate drop.
    pub highlight: Duration,
    /// Time spent in the current active phase.
    phase_elapsed: Duration,
    /// Whether this run of the row will fail (scripted, not random).
    will_fail: bool,
    target_lufs: f32,
}

impl Row {
    /// Time spent in the current Measuring/Normalizing phase.
    pub fn phase_elapsed(&self) -> Duration {
        self.phase_elapsed
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct AddResult {
    pub added: usize,
    pub duplicates: usize,
    pub rejected: usize,
}

/// What a `tick` changed, so the view knows whether to redraw or notify.
#[derive(Debug, Default, PartialEq)]
pub struct TickResult {
    pub changed: bool,
    /// The last pending row just finished: the batch is complete.
    pub batch_finished: bool,
}

#[derive(Default)]
pub struct Queue {
    rows: Vec<Row>,
    next_id: u64,
}

impl Queue {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Adds dropped or browsed paths. Folders and non-audio files are rejected
    /// (D-05); a path already in the queue is highlighted instead of re-added.
    pub fn add_paths(&mut self, paths: &[PathBuf], target_lufs: f32) -> AddResult {
        let mut result = AddResult::default();
        for path in paths {
            if !is_audio_file(path) {
                result.rejected += 1;
                continue;
            }
            if let Some(row) = self.rows.iter_mut().find(|row| row.path == *path) {
                row.highlight = HIGHLIGHT_TIME;
                result.duplicates += 1;
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            self.rows.push(Row {
                id,
                path: path.clone(),
                state: RowState::Waiting,
                details_open: false,
                highlight: Duration::ZERO,
                phase_elapsed: Duration::ZERO,
                will_fail: scripted_failure(id, path),
                target_lufs,
            });
            result.added += 1;
        }
        result
    }

    /// Inserts a row frozen in a given state (demo/screenshot mode).
    pub fn push_demo(&mut self, path: PathBuf, state: RowState, details_open: bool) {
        let id = self.next_id;
        self.next_id += 1;
        self.rows.push(Row {
            id,
            path,
            state,
            details_open,
            highlight: Duration::ZERO,
            phase_elapsed: Duration::ZERO,
            will_fail: false,
            target_lufs: -14.0,
        });
    }

    /// True while anything still needs a timer: pending rows or a highlight.
    pub fn needs_tick(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.state.is_pending() || !row.highlight.is_zero())
    }

    pub fn pending_count(&self) -> usize {
        self.rows.iter().filter(|r| r.state.is_pending()).count()
    }

    /// Advances the fake workers by `dt`.
    pub fn tick(&mut self, dt: Duration) -> TickResult {
        let was_pending = self.pending_count() > 0;
        let mut changed = false;

        for row in &mut self.rows {
            if !row.highlight.is_zero() {
                row.highlight = row.highlight.saturating_sub(dt);
                changed = true;
            }
        }

        // Start waiting rows while a fake worker is free.
        let mut active = self.rows.iter().filter(|r| r.state.is_active()).count();
        for row in &mut self.rows {
            if active >= WORKERS {
                break;
            }
            if row.state == RowState::Waiting {
                row.state = RowState::Measuring;
                row.phase_elapsed = Duration::ZERO;
                active += 1;
                changed = true;
            }
        }

        for row in &mut self.rows {
            if !row.state.is_active() {
                continue;
            }
            row.phase_elapsed += dt;
            changed = true;
            match row.state {
                RowState::Measuring if row.phase_elapsed >= MEASURE_TIME => {
                    row.phase_elapsed = Duration::ZERO;
                    row.state = RowState::Normalizing { percent: 0 };
                }
                RowState::Normalizing { .. } => {
                    let t = row.phase_elapsed.as_secs_f32() / NORMALIZE_TIME.as_secs_f32();
                    if row.will_fail && t >= 0.35 {
                        row.state = RowState::Failed {
                            reason: "Can't read this file",
                            detail: fake_stderr(&row.path),
                        };
                    } else if t >= 1.0 {
                        let (before, after) = fake_loudness(&row.path, row.target_lufs);
                        row.state = RowState::Done {
                            before_lufs: before,
                            after_lufs: after,
                        };
                    } else {
                        row.state = RowState::Normalizing {
                            percent: progress_curve(t),
                        };
                    }
                }
                _ => {}
            }
        }

        TickResult {
            changed,
            batch_finished: was_pending && self.pending_count() == 0,
        }
    }

    pub fn cancel_all(&mut self) -> usize {
        let mut n = 0;
        for row in &mut self.rows {
            if row.state.is_pending() {
                row.state = RowState::Cancelled;
                n += 1;
            }
        }
        n
    }

    /// Retry puts a failed or cancelled row back in line. A retried row
    /// succeeds, so the retry path is visible end to end.
    pub fn retry(&mut self, id: u64, target_lufs: f32) {
        if let Some(row) = self.rows.iter_mut().find(|r| r.id == id)
            && matches!(row.state, RowState::Failed { .. } | RowState::Cancelled)
        {
            row.state = RowState::Waiting;
            row.details_open = false;
            row.will_fail = false;
            row.target_lufs = target_lufs;
        }
    }

    pub fn toggle_details(&mut self, id: u64) {
        if let Some(row) = self.rows.iter_mut().find(|r| r.id == id) {
            row.details_open = !row.details_open;
        }
    }

    /// Removes Done rows (handoff §4.1 "clear completed").
    pub fn clear_completed(&mut self) {
        self.rows
            .retain(|row| !matches!(row.state, RowState::Done { .. }));
    }

    pub fn row(&self, id: u64) -> Option<&Row> {
        self.rows.iter().find(|r| r.id == id)
    }

    /// "3 of 5 done, 1 failed" (handoff §4.1).
    pub fn summary(&self) -> String {
        let total = self.rows.len();
        let done = self
            .rows
            .iter()
            .filter(|r| matches!(r.state, RowState::Done { .. }))
            .count();
        let failed = self
            .rows
            .iter()
            .filter(|r| matches!(r.state, RowState::Failed { .. }))
            .count();
        let cancelled = self
            .rows
            .iter()
            .filter(|r| r.state == RowState::Cancelled)
            .count();
        let mut s = format!("{done} of {total} done");
        if failed > 0 {
            s.push_str(&format!(", {failed} failed"));
        }
        if cancelled > 0 {
            s.push_str(&format!(", {cancelled} cancelled"));
        }
        s
    }
}

pub fn is_audio_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| AUDIO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Only files whose name contains "broken" fail, so a non-Latin name never
/// looks like a bug. Retrying a failed row succeeds.
fn scripted_failure(_id: u64, path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy().to_lowercase().contains("broken"))
        .unwrap_or(false)
}

/// Fast start, slow middle, small stalls: looks like ffmpeg `-progress`.
fn progress_curve(t: f32) -> u8 {
    let eased = 1.0 - (1.0 - t).powf(1.6);
    let stall = if (0.42..0.5).contains(&t) { 0.03 } else { 0.0 };
    ((eased - stall).clamp(0.0, 0.99) * 100.0) as u8
}

fn path_hash(path: &Path) -> u64 {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

/// Plausible before/after numbers derived from the path (stable per file).
pub fn fake_loudness(path: &Path, target: f32) -> (f32, f32) {
    let h = path_hash(path);
    let before = -30.0 + (h % 220) as f32 / 10.0; // -30.0 ..= -8.1
    let after = target + ((h >> 8) % 5) as f32 / 10.0 - 0.2; // target ± 0.2
    (before, after)
}

fn fake_stderr(path: &Path) -> String {
    format!(
        "[in#0 @ 0x5581d2c4e5c0] Error opening input: Invalid data found when processing input\n\
         Error opening input file {}.\n\
         Error opening input files: Invalid data found when processing input\n\
         (placeholder output: the spike does not run a real engine)",
        path.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A temp dir with the given files, removed when dropped.
    struct TempFiles {
        dir: PathBuf,
        paths: Vec<PathBuf>,
    }

    impl Drop for TempFiles {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn temp_files(names: &[&str]) -> TempFiles {
        let dir = std::env::temp_dir().join(format!(
            "gpui-shell-test-{}-{}",
            std::process::id(),
            path_hash(Path::new(names.join("|").as_str()))
        ));
        fs::create_dir_all(&dir).unwrap();
        let paths = names
            .iter()
            .map(|n| {
                let p = dir.join(n);
                fs::write(&p, b"x").unwrap();
                p
            })
            .collect();
        TempFiles { dir, paths }
    }

    fn run_to_end(q: &mut Queue) -> usize {
        let mut finished_events = 0;
        for _ in 0..10_000 {
            if q.tick(Duration::from_millis(50)).batch_finished {
                finished_events += 1;
            }
            if !q.needs_tick() {
                break;
            }
        }
        finished_events
    }

    #[test]
    fn walks_every_state_and_finishes_once() {
        let t = temp_files(&[
            "a.wav",
            "tést 音楽 file (1).wav",
            "c.flac",
            "привет мир.mp3",
            "broken.wav",
        ]);
        let paths = &t.paths;
        let mut q = Queue::default();
        assert_eq!(q.add_paths(paths, -14.0).added, 5);
        q.tick(Duration::from_millis(50));
        let active = q.rows().iter().filter(|r| r.state.is_active()).count();
        assert_eq!(active, WORKERS, "never more than WORKERS active");
        assert_eq!(run_to_end(&mut q), 1, "batch_finished fires exactly once");
        // Only "broken" fails; non-Latin names succeed.
        assert_eq!(q.summary(), "4 of 5 done, 1 failed");
        assert!(matches!(q.rows()[4].state, RowState::Failed { .. }));
        // Paths are kept exactly as dropped.
        assert_eq!(q.rows()[1].path, paths[1]);
    }

    #[test]
    fn rejects_folders_and_non_audio_and_dedupes() {
        let t = temp_files(&["x.wav", "notes.txt"]);
        let (dir, paths) = (&t.dir, &t.paths);
        let mut q = Queue::default();
        let r = q.add_paths(&[paths[0].clone(), paths[1].clone(), dir.clone()], -14.0);
        assert_eq!(
            r,
            AddResult {
                added: 1,
                duplicates: 0,
                rejected: 2
            }
        );
        let r = q.add_paths(&[paths[0].clone()], -14.0);
        assert_eq!(r.duplicates, 1);
        assert!(!q.rows()[0].highlight.is_zero());
    }

    #[test]
    fn cancel_retry_and_clear() {
        let t = temp_files(&["1.wav", "2.wav", "3.wav"]);
        let mut q = Queue::default();
        q.add_paths(&t.paths, -14.0);
        q.tick(Duration::from_millis(50));
        assert_eq!(q.cancel_all(), 3);
        assert_eq!(q.summary(), "0 of 3 done, 3 cancelled");
        let id = q.rows()[0].id;
        q.retry(id, -16.0);
        run_to_end(&mut q);
        assert!(
            matches!(q.rows()[0].state, RowState::Done { after_lufs, .. } if (after_lufs + 16.0).abs() <= 0.21)
        );
        q.clear_completed();
        assert_eq!(q.rows().len(), 2);
    }
}
