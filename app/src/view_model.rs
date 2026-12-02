//! What the window shows, as plain data: queue [`Event`]s reduced into rows,
//! and every user-visible text the views print.
//!
//! Pure Rust, no GPUI types, so all of it is unit-tested. The views only
//! render this and call [`loudnorm_core::queue::Queue`] methods; nothing here
//! changes the queue (handoff decision 6).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use loudnorm_core::errors::{Action, FailureKind};
use loudnorm_core::queue::{AddResult, Event, JobId, RejectReason, Summary};
use loudnorm_core::settings::{Naming, OutputFormat, SaveLocation, Settings, Target};

/// The text of the app-level engine error (§4.4).
pub const ENGINE_ERROR: &str = "Loudnorm's audio engine is missing or damaged. Reinstall Loudnorm.";

/// The tooltip of an "≈" after value (D-34).
pub const ESTIMATE_TOOLTIP: &str = "Estimated. This lossy file was not measured again after \
     encoding, and encoding can move its loudness slightly.";

/// The hint on a row that stayed under the target (D-27).
pub const LIMITED_HINT: &str = "Limited by the peak ceiling";
/// Its tooltip.
pub const LIMITED_TOOLTIP: &str = "Raising this file to the target would push its peaks over \
     the true peak ceiling, so it was kept a little quieter.";

/// The overwrite-original warning (§4.2, D-35).
pub const OVERWRITE_TITLE: &str = "Replace your original files?";
pub const OVERWRITE_WARNING: &str = "Each original will be replaced by a re-encoded copy. \
     Embedded cover art, WAV bext, cue and smpl chunks, MP3 ratings (POPM) and similar \
     non-audio data may be lost, and ID3 2.3 tags become ID3 2.4. Lossy originals (MP3, AAC, \
     Ogg, Opus, WMA) go through one more generation of encoding. A file that is damaged \
     or shorter than its header says is never replaced. Unreadable data after the end of \
     the audio is tolerated only in MP3 (with a Xing/Info header), FLAC, WAV, AIFF and \
     M4A files, whose copies stop at the length in their header: damage in the last half \
     second of their audio may go unnoticed, and if the header understates the length by \
     less than half a second, that much audio at the very end is cut. Damage the engine \
     cannot detect at all is carried into the copy, such as a WMA with corrupted bytes \
     mid-file or an MP3 cut off mid-frame. This can't be undone.";
pub const OVERWRITE_CONFIRM: &str = "Replace originals";
/// The safe default of that warning.
pub const OVERWRITE_KEEP: &str = "Keep the originals";

/// The one-time note explaining the defaults (§4.1).
pub const DEFAULTS_NOTE: &str = "Files are made as loud as typical streaming (−14 LUFS) with \
     peaks kept under −1 dBTP. Each copy is saved next to its original with “_normalized” \
     added to the name; originals are never changed. You can change this in Settings.";

// ---- rows -------------------------------------------------------------------

/// Where a row is (handoff §4.3).
#[derive(Debug, Clone, PartialEq)]
pub enum RowState {
    Waiting,
    Measuring,
    Normalizing {
        /// 0–100, never goes down within one run.
        percent: f32,
    },
    Verifying,
    Done(DoneInfo),
    Failed {
        kind: FailureKind,
        detail: String,
    },
    Cancelled,
    Skipped {
        reason: String,
    },
}

/// The result of a finished file.
#[derive(Debug, Clone, PartialEq)]
pub struct DoneInfo {
    pub before_lufs: f64,
    pub after_lufs: f64,
    pub after_tp: f64,
    /// Computed, not measured (D-34): shown with "≈".
    pub estimate: bool,
    /// Kept under the target by the peak ceiling (D-27).
    pub limited_by_peak: bool,
    pub output: PathBuf,
}

/// How a row is styled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Waiting: the dimmed row.
    Dimmed,
    /// Measuring, normalizing or verifying.
    Active,
    Success,
    Danger,
    /// Cancelled or skipped: not an error.
    Neutral,
}

/// A control a row offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    /// Stop this file.
    Cancel,
    /// Show the output in the file manager.
    Reveal,
    /// Show or hide the technical detail.
    Details,
    Retry,
    /// Open the settings screen (output folder not writable).
    OpenSettings,
}

/// One dropped file.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: JobId,
    pub path: PathBuf,
    pub state: RowState,
    /// Waits for the Start button ("start on drop" was off).
    pub held: bool,
    /// When the current state began, for the elapsed counter.
    pub since: Instant,
    /// Counts highlights, so a timer only ends the latest one.
    pub highlight_generation: u64,
    /// Highlighted because the file was dropped again (§4.4).
    pub highlighted: bool,
    pub details_open: bool,
}

impl Row {
    fn new(id: JobId, path: PathBuf, now: Instant) -> Self {
        Self {
            id,
            path,
            state: RowState::Waiting,
            held: false,
            since: now,
            highlight_generation: 0,
            highlighted: false,
            details_open: false,
        }
    }

    fn set(&mut self, state: RowState, now: Instant) {
        self.state = state;
        self.since = now;
    }

    /// The file name as dropped.
    pub fn file_name(&self) -> String {
        display_name(&self.path)
    }

    /// The folder the file is in.
    pub fn folder(&self) -> String {
        self.path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    }

    /// Running: measuring, normalizing or verifying.
    pub fn is_running(&self) -> bool {
        matches!(
            self.state,
            RowState::Measuring | RowState::Normalizing { .. } | RowState::Verifying
        )
    }

    /// Waiting or running.
    pub fn is_unfinished(&self) -> bool {
        self.state == RowState::Waiting || self.is_running()
    }

    pub fn tone(&self) -> Tone {
        match self.state {
            RowState::Waiting => Tone::Dimmed,
            RowState::Measuring | RowState::Normalizing { .. } | RowState::Verifying => {
                Tone::Active
            }
            RowState::Done(_) => Tone::Success,
            RowState::Failed { .. } => Tone::Danger,
            RowState::Cancelled | RowState::Skipped { .. } => Tone::Neutral,
        }
    }

    /// Shows an animated activity indicator (unless motion is reduced).
    pub fn shows_activity(&self) -> bool {
        matches!(self.state, RowState::Measuring | RowState::Verifying)
    }

    /// The bar value while normalizing.
    pub fn progress(&self) -> Option<f32> {
        match self.state {
            RowState::Normalizing { percent } => Some(percent),
            _ => None,
        }
    }

    /// The short status text. With `reduced_motion` there is no spinner, so
    /// a long measure shows an elapsed counter instead (the spike's design).
    pub fn status(&self, now: Instant, reduced_motion: bool) -> String {
        let elapsed = |label: &str| {
            let d = now.saturating_duration_since(self.since);
            if reduced_motion && d >= Duration::from_secs(1) {
                format!("{label} {}", format_elapsed(d))
            } else {
                label.to_owned()
            }
        };
        match &self.state {
            RowState::Waiting if self.held => "Waiting for Start".to_owned(),
            RowState::Waiting => "Waiting".to_owned(),
            RowState::Measuring => elapsed("Measuring…"),
            RowState::Normalizing { percent } => {
                format!("Normalizing {}%", percent.clamp(0.0, 100.0).floor() as u32)
            }
            RowState::Verifying => elapsed("Verifying…"),
            RowState::Done(d) => {
                let approx = if d.estimate { "≈ " } else { "" };
                format!(
                    "{} → {approx}{} LUFS",
                    format_lufs(d.before_lufs),
                    format_lufs(d.after_lufs)
                )
            }
            RowState::Failed { kind, .. } => kind.message().to_owned(),
            RowState::Cancelled => "Cancelled".to_owned(),
            RowState::Skipped { .. } => "Skipped".to_owned(),
        }
    }

    /// The second line under the file name: where the copy went, why it
    /// was skipped, or the folder the file is in.
    pub fn subtitle(&self) -> String {
        match &self.state {
            RowState::Done(d) => format!("Saved as {}", display_name(&d.output)),
            RowState::Skipped { reason } => reason.clone(),
            _ => self.folder(),
        }
    }

    /// An extra hint and its tooltip: the peak-ceiling limit (D-27).
    pub fn hint(&self) -> Option<(&'static str, &'static str)> {
        match &self.state {
            RowState::Done(d) if d.limited_by_peak => Some((LIMITED_HINT, LIMITED_TOOLTIP)),
            _ => None,
        }
    }

    /// The tooltip of the status text, if any: estimates (D-34).
    pub fn status_tooltip(&self) -> Option<&'static str> {
        match &self.state {
            RowState::Done(d) if d.estimate => Some(ESTIMATE_TOOLTIP),
            _ => None,
        }
    }

    /// The raw technical detail, shown on request (§4.4).
    pub fn detail(&self) -> Option<&str> {
        match &self.state {
            RowState::Failed { detail, .. } => Some(detail),
            _ => None,
        }
    }

    /// The controls, each with whether it is enabled. Retry is disabled
    /// while the engine is broken (the queue refuses it, D-41).
    pub fn actions(&self, engine_broken: bool) -> Vec<(RowAction, bool)> {
        let retry = (RowAction::Retry, !engine_broken);
        match &self.state {
            RowState::Waiting
            | RowState::Measuring
            | RowState::Normalizing { .. }
            | RowState::Verifying => vec![(RowAction::Cancel, true)],
            RowState::Done(_) => vec![(RowAction::Reveal, true)],
            RowState::Failed { kind, .. } => match kind.action() {
                Action::OpenSettings => {
                    vec![(RowAction::Details, true), (RowAction::OpenSettings, true)]
                }
                Action::Retry | Action::RetryWithDetails => vec![(RowAction::Details, true), retry],
            },
            RowState::Cancelled => vec![retry],
            RowState::Skipped { .. } => Vec::new(),
        }
    }
}

/// Something the view does in response to an event, beyond redrawing.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Scroll to row `index` and end its highlight after a moment (pass
    /// `generation` to [`ViewModel::end_highlight`]).
    Highlight {
        id: JobId,
        index: usize,
        generation: u64,
    },
    /// Switch to the app-level engine error (§4.4, D-41).
    EngineBroken,
    /// The batch ended (the notification: [`batch_notification`]).
    BatchFinished(Summary),
}

/// The rows and counts of the queue, as reduced from its events.
#[derive(Debug, Default)]
pub struct ViewModel {
    rows: Vec<Row>,
    summary: Summary,
    engine_broken: Option<String>,
    last_output: Option<PathBuf>,
    /// Accepted while "start on drop" was off, `Queued` not seen yet.
    held_pending: Vec<JobId>,
}

impl ViewModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one queue event. `now` dates state changes.
    pub fn apply(&mut self, event: Event, now: Instant) -> Option<Effect> {
        match event {
            Event::Queued { id, path } => {
                if let Some(row) = self.row_mut(id) {
                    // A retry: the same row runs again.
                    row.set(RowState::Waiting, now);
                    row.held = false;
                    row.details_open = false;
                } else {
                    let mut row = Row::new(id, path, now);
                    if let Some(i) = self.held_pending.iter().position(|&h| h == id) {
                        self.held_pending.swap_remove(i);
                        row.held = true;
                    }
                    self.rows.push(row);
                }
            }
            Event::Measuring { id } => self.set(id, RowState::Measuring, now),
            Event::Normalizing { id, percent } => {
                if let Some(row) = self.row_mut(id) {
                    let percent = if percent.is_finite() {
                        percent.clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    // Keep `since` for the whole encode.
                    match &mut row.state {
                        RowState::Normalizing { percent: p } => *p = p.max(percent),
                        _ => row.set(RowState::Normalizing { percent }, now),
                    }
                }
            }
            Event::Verifying { id } => self.set(id, RowState::Verifying, now),
            Event::Done {
                id,
                before_lufs,
                after_lufs,
                after_tp,
                after_is_estimate,
                limited_by_peak,
                output,
                warnings: _,
            } => {
                if self.row(id).is_some() {
                    self.last_output = Some(output.clone());
                }
                self.set(
                    id,
                    RowState::Done(DoneInfo {
                        before_lufs,
                        after_lufs,
                        after_tp,
                        estimate: after_is_estimate,
                        limited_by_peak,
                        output,
                    }),
                    now,
                );
            }
            Event::Failed { id, kind, detail } => {
                self.set(id, RowState::Failed { kind, detail }, now);
            }
            Event::Cancelled { id } => self.set(id, RowState::Cancelled, now),
            Event::Skipped { id, reason } => self.set(id, RowState::Skipped { reason }, now),
            Event::Highlight { id } => {
                let index = self.rows.iter().position(|r| r.id == id)?;
                let row = &mut self.rows[index];
                row.highlight_generation += 1;
                row.highlighted = true;
                return Some(Effect::Highlight {
                    id,
                    index,
                    generation: row.highlight_generation,
                });
            }
            Event::Cleared { ids } => self.rows.retain(|r| !ids.contains(&r.id)),
            Event::EngineBroken { detail } => {
                self.engine_broken = Some(detail);
                return Some(Effect::EngineBroken);
            }
            Event::Summary(s) => self.summary = s,
            Event::BatchFinished { summary } => {
                self.summary = summary;
                return Some(Effect::BatchFinished(summary));
            }
        }
        None
    }

    fn set(&mut self, id: JobId, state: RowState, now: Instant) {
        if let Some(row) = self.row_mut(id) {
            row.set(state, now);
        }
    }

    fn row_mut(&mut self, id: JobId) -> Option<&mut Row> {
        self.rows.iter_mut().find(|r| r.id == id)
    }

    pub fn row(&self, id: JobId) -> Option<&Row> {
        self.rows.iter().find(|r| r.id == id)
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// "3 of 5 done, 1 failed" (§4.1).
    pub fn summary_text(&self) -> String {
        summary_text(&self.summary)
    }

    /// The detail of the broken engine, once [`Event::EngineBroken`] came.
    pub fn engine_broken(&self) -> Option<&str> {
        self.engine_broken.as_deref()
    }

    /// The folder of the most recent output, for "Open output folder".
    pub fn last_output_folder(&self) -> Option<&Path> {
        self.last_output.as_deref().and_then(Path::parent)
    }

    /// Rows `ids` were accepted while "start on drop" was off: they wait
    /// for the Start button. Their `Queued` events may come later.
    pub fn mark_held(&mut self, ids: &[JobId]) {
        for &id in ids {
            match self.row_mut(id) {
                Some(row) if row.state == RowState::Waiting => row.held = true,
                Some(_) => {}
                None => self.held_pending.push(id),
            }
        }
    }

    /// The Start button was pressed ([`loudnorm_core::queue::Queue::start`]).
    pub fn release_held(&mut self) {
        self.held_pending.clear();
        for row in &mut self.rows {
            row.held = false;
        }
    }

    /// Some rows wait for the Start button.
    pub fn has_held(&self) -> bool {
        self.rows
            .iter()
            .any(|r| r.held && r.state == RowState::Waiting)
    }

    /// Ends the highlight of row `id` if `generation` is still its latest.
    pub fn end_highlight(&mut self, id: JobId, generation: u64) -> bool {
        match self.row_mut(id) {
            Some(row) if row.highlighted && row.highlight_generation == generation => {
                row.highlighted = false;
                true
            }
            _ => false,
        }
    }

    pub fn toggle_details(&mut self, id: JobId) {
        if let Some(row) = self.row_mut(id) {
            row.details_open = !row.details_open;
        }
    }

    /// "Cancel all" has something to cancel.
    pub fn can_cancel_all(&self) -> bool {
        self.rows.iter().any(Row::is_unfinished)
    }

    /// "Clear completed" has something to clear.
    pub fn can_clear_completed(&self) -> bool {
        self.rows.iter().any(|r| !r.is_unfinished())
    }

    /// Some row is measuring or verifying: the elapsed counters need a
    /// timer in reduced-motion mode.
    pub fn has_elapsed_counters(&self) -> bool {
        self.rows.iter().any(Row::shows_activity)
    }
}

/// Rows that would be lost by closing now: running ones, and waiting ones
/// unless a broken engine holds them back for good (D-41). Zero means the
/// app quits without asking.
pub fn rows_still_to_run(s: &Summary, engine_broken: bool) -> usize {
    if engine_broken {
        s.active
    } else {
        s.active + s.waiting
    }
}

/// "3 of 5 done, 1 failed", plus cancelled and skipped counts when non-zero.
pub fn summary_text(s: &Summary) -> String {
    let mut text = format!("{} of {} done", s.done, s.total);
    for (n, what) in [
        (s.failed, "failed"),
        (s.cancelled, "cancelled"),
        (s.skipped, "skipped"),
    ] {
        if n > 0 {
            text.push_str(&format!(", {n} {what}"));
        }
    }
    text
}

// ---- notifications ------------------------------------------------------------

/// The "batch complete" notification (§3 step 6) as (title, body), or
/// `None` when none is due: the setting is off, the window is in front (the
/// user sees the summary), the engine broke during the batch (the app-level
/// error says more, D-41), the app is closing, or nothing ran.
pub fn batch_notification(
    s: &Summary,
    notify_on_complete: bool,
    window_active: bool,
    engine_broken: bool,
    closing: bool,
) -> Option<(&'static str, String)> {
    if !notify_on_complete || window_active || engine_broken || closing || s.total == 0 {
        return None;
    }
    Some(("Loudnorm", summary_text(s)))
}

// ---- drops ------------------------------------------------------------------

/// The brief notice after a drop with rejected or duplicate files (§4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropNotice {
    /// "2 skipped · 1 already in the queue"
    pub title: String,
    /// One line per reason: "Not an audio file: notes.txt, cover.jpg"
    pub lines: Vec<String>,
}

/// How many names a notice line lists before "and N more".
const NOTICE_NAMES: usize = 3;

/// The notice for one [`AddResult`], or `None` if every file was queued.
pub fn drop_notice(result: &AddResult) -> Option<DropNotice> {
    let mut parts = Vec::new();
    if !result.rejected.is_empty() {
        parts.push(format!("{} skipped", result.rejected.len()));
    }
    if !result.duplicates.is_empty() {
        parts.push(format!("{} already in the queue", result.duplicates.len()));
    }
    if parts.is_empty() {
        return None;
    }
    // Group by reason, in drop order.
    let mut groups: Vec<(RejectReason, Vec<String>)> = Vec::new();
    for r in &result.rejected {
        let name = display_name(&r.path);
        match groups.iter_mut().find(|(reason, _)| *reason == r.reason) {
            Some((_, names)) => names.push(name),
            None => groups.push((r.reason, vec![name])),
        }
    }
    let lines = groups
        .into_iter()
        .map(|(reason, names)| {
            let shown: Vec<&str> = names
                .iter()
                .take(NOTICE_NAMES)
                .map(String::as_str)
                .collect();
            let mut list = shown.join(", ");
            if names.len() > NOTICE_NAMES {
                list.push_str(&format!(" and {} more", names.len() - NOTICE_NAMES));
            }
            format!("{}: {list}", reason.message())
        })
        .collect();
    Some(DropNotice {
        title: parts.join(" · "),
        lines,
    })
}

// ---- settings text ----------------------------------------------------------

/// The preset choices of the loudness target, in screen order.
pub const TARGET_CHOICES: [&str; 4] = [
    "Streaming (−14 LUFS)",
    "Podcast (−16 LUFS)",
    "Broadcast (−23 LUFS)",
    "Custom",
];

/// The index of `target` in [`TARGET_CHOICES`].
pub fn target_index(target: &Target) -> usize {
    match target {
        Target::Streaming => 0,
        Target::Podcast => 1,
        Target::Broadcast => 2,
        Target::Custom(_) => 3,
    }
}

/// The target for choice `index`; Custom uses `custom_lufs`.
pub fn target_for_index(index: usize, custom_lufs: f64) -> Target {
    match index {
        0 => Target::Streaming,
        1 => Target::Podcast,
        2 => Target::Broadcast,
        _ => Target::Custom(custom_lufs),
    }
}

/// "−14 LUFS (Streaming)"
pub fn target_label(target: &Target) -> String {
    let name = match target {
        Target::Streaming => "Streaming",
        Target::Podcast => "Podcast",
        Target::Broadcast => "Broadcast",
        Target::Custom(_) => "Custom",
    };
    format!("{} LUFS ({name})", format_number(target.lufs()))
}

/// The status line (§3, §4.1): the target and where files go.
/// "Target: −14 LUFS (Streaming) · Saving next to the originals"
pub fn status_line(s: &Settings) -> String {
    let flac = s.output_format == OutputFormat::Lossless;
    let place = match &s.save_location {
        SaveLocation::NextToOriginal => "next to the originals".to_owned(),
        SaveLocation::Folder(dir) => format!("to {}", dir.display()),
    };
    let saving = match (&s.naming, flac) {
        (Naming::Suffix(_), false) => format!("Saving {place}"),
        (Naming::Suffix(_), true) => format!("Saving as FLAC {place}"),
        (Naming::OverwriteOriginal, false) => "Replacing the originals".to_owned(),
        (Naming::OverwriteOriginal, true) => {
            "Replacing FLAC originals, other files saved as FLAC next to them".to_owned()
        }
    };
    format!("Target: {} · {saving}", target_label(&s.target))
}

/// The live file-name preview under the naming choice:
/// "Saved as: song_normalized.wav".
pub fn saved_as_preview(s: &Settings) -> String {
    let ext = match s.output_format {
        OutputFormat::SameAsInput => "wav",
        OutputFormat::Lossless => "flac",
    };
    match &s.naming {
        Naming::Suffix(suffix) => format!("Saved as: song{suffix}.{ext}"),
        Naming::OverwriteOriginal if ext == "wav" => "Saved as: song.wav, replacing it".to_owned(),
        Naming::OverwriteOriginal => {
            "Saved as: song.flac (a FLAC original is replaced, others are kept)".to_owned()
        }
    }
}

/// The "rename with a counter" choice, with an example name that follows
/// the current suffix and format: "Add a number (song_normalized (2).wav)".
pub fn counter_choice(s: &Settings) -> String {
    let ext = match s.output_format {
        OutputFormat::SameAsInput => "wav",
        OutputFormat::Lossless => "flac",
    };
    let suffix = match &s.naming {
        Naming::Suffix(suffix) => suffix.as_str(),
        Naming::OverwriteOriginal => "",
    };
    format!("Add a number (song{suffix} (2).{ext})")
}

/// Whether the conflict policy has no effect: replacing originals in the
/// same format, each output is its own input.
pub fn conflict_unused(s: &Settings) -> bool {
    s.naming == Naming::OverwriteOriginal && s.output_format == OutputFormat::SameAsInput
}

/// The hint under the conflict policy in "replace the original" mode.
pub fn conflict_hint(s: &Settings) -> Option<&'static str> {
    match (&s.naming, s.output_format) {
        (Naming::OverwriteOriginal, OutputFormat::SameAsInput) => {
            Some("Not used: each file replaces its own original.")
        }
        (Naming::OverwriteOriginal, OutputFormat::Lossless) => Some(
            "Used only for files that are not FLAC: their FLAC copy is a new file next to them.",
        ),
        (Naming::Suffix(_), _) => None,
    }
}

/// Why `draft` can't be the file name suffix, or `None` if it can. Uses
/// [`Settings::sanitized`], the one set of rules (D-16, D-19).
pub fn suffix_problem(draft: &str) -> Option<&'static str> {
    let probe = Settings {
        naming: Naming::Suffix(draft.to_owned()),
        ..Settings::default()
    };
    let (_, corrected) = probe.sanitized();
    if !corrected.contains(&"naming") {
        return None;
    }
    const FORBIDDEN: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
    Some(if draft.trim().is_empty() {
        "Enter a suffix"
    } else if draft.chars().any(|c| FORBIDDEN.contains(&c)) {
        "A suffix can't contain / \\ : * ? \" < > |"
    } else if draft.ends_with(['.', ' ']) {
        "A suffix can't end with a dot or a space"
    } else if draft.chars().count() > 64 {
        "A suffix can be 64 characters at most"
    } else {
        "This suffix has a character that can't be used in file names"
    })
}

/// `current` with `edit` applied and validated by [`Settings::sanitized`]
/// (D-16), as every settings change must be before it is saved.
pub fn edited(current: &Settings, edit: impl FnOnce(&mut Settings)) -> Settings {
    let mut next = current.clone();
    edit(&mut next);
    next.sanitized().0
}

// ---- formatting -------------------------------------------------------------

/// One decimal, with a real minus sign: "−14.0".
pub fn format_lufs(v: f64) -> String {
    let s = format!("{:.1}", v.abs());
    if v < 0.0 && s != "0.0" {
        format!("−{s}")
    } else {
        s
    }
}

/// Like [`format_lufs`] but without a trailing ".0": "−14", "−18.5".
pub fn format_number(v: f64) -> String {
    let s = format_lufs(v);
    s.strip_suffix(".0").map(str::to_owned).unwrap_or(s)
}

/// A number field's text with a decimal comma as a dot and the real minus
/// sign as an ASCII one (what the field shows after each keystroke).
pub fn normalize_number_text(text: &str) -> String {
    text.replace(',', ".").replace(['−', '–'], "-")
}

/// Parses a number typed by the user: accepts the real minus sign and a
/// decimal comma. `None` for anything else.
pub fn parse_number(text: &str) -> Option<f64> {
    let t = text.trim().replace(['−', '–'], "-").replace(',', ".");
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// "12 s" under a minute, "1:05" after.
pub fn format_elapsed(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{}:{:02}", s / 60, s % 60)
    } else {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    }
}

/// The file name of `path`, or the whole path if it has none.
fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use loudnorm_core::queue::Rejection;

    fn id(n: u64) -> JobId {
        JobId(n)
    }

    fn queued(n: u64, name: &str) -> Event {
        Event::Queued {
            id: id(n),
            path: PathBuf::from(format!("/music/{name}")),
        }
    }

    fn done(n: u64, estimate: bool, limited: bool) -> Event {
        Event::Done {
            id: id(n),
            before_lufs: -23.44,
            after_lufs: -14.0,
            after_tp: -1.2,
            after_is_estimate: estimate,
            limited_by_peak: limited,
            output: PathBuf::from(format!("/music/out/{n}_normalized.wav")),
            warnings: vec!["ignored".into()],
        }
    }

    fn summary(total: usize, done: usize, failed: usize) -> Summary {
        Summary {
            total,
            done,
            failed,
            ..Summary::default()
        }
    }

    /// Applies events at one instant; returns the effects.
    fn run(vm: &mut ViewModel, events: Vec<Event>, now: Instant) -> Vec<Effect> {
        events
            .into_iter()
            .filter_map(|e| vm.apply(e, now))
            .collect()
    }

    fn state(vm: &ViewModel, n: u64) -> &RowState {
        &vm.row(id(n)).expect("row").state
    }

    fn status(vm: &ViewModel, n: u64, now: Instant) -> String {
        vm.row(id(n)).unwrap().status(now, false)
    }

    #[test]
    fn a_successful_file_goes_through_every_state() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        run(&mut vm, vec![queued(1, "a.wav")], t);
        let row = vm.row(id(1)).unwrap();
        assert_eq!(row.state, RowState::Waiting);
        assert_eq!(row.tone(), Tone::Dimmed);
        assert_eq!(row.status(t, false), "Waiting");
        assert_eq!(row.file_name(), "a.wav");
        assert_eq!(row.subtitle(), "/music");
        assert_eq!(row.actions(false), vec![(RowAction::Cancel, true)]);

        run(&mut vm, vec![Event::Measuring { id: id(1) }], t);
        let row = vm.row(id(1)).unwrap();
        assert_eq!(row.tone(), Tone::Active);
        assert!(row.shows_activity());
        assert_eq!(row.status(t, false), "Measuring…");
        assert_eq!(row.actions(false), vec![(RowAction::Cancel, true)]);

        for p in [0.0, 12.5, 42.9] {
            vm.apply(
                Event::Normalizing {
                    id: id(1),
                    percent: p,
                },
                t,
            );
        }
        let row = vm.row(id(1)).unwrap();
        assert_eq!(row.progress(), Some(42.9));
        assert_eq!(row.status(t, false), "Normalizing 42%");
        assert!(!row.shows_activity());

        vm.apply(Event::Verifying { id: id(1) }, t);
        assert_eq!(status(&vm, 1, t), "Verifying…");
        assert!(vm.row(id(1)).unwrap().shows_activity());

        let effect = vm.apply(done(1, false, false), t);
        assert_eq!(effect, None);
        let row = vm.row(id(1)).unwrap();
        assert_eq!(row.tone(), Tone::Success);
        assert_eq!(row.status(t, false), "−23.4 → −14.0 LUFS");
        assert_eq!(row.subtitle(), "Saved as 1_normalized.wav");
        assert_eq!(row.status_tooltip(), None);
        assert_eq!(row.hint(), None);
        assert_eq!(row.actions(false), vec![(RowAction::Reveal, true)]);
        assert_eq!(vm.last_output_folder(), Some(Path::new("/music/out")));
    }

    #[test]
    fn estimates_and_peak_limits_are_marked() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        run(
            &mut vm,
            vec![queued(1, "a.mp3"), done(1, true, true), queued(2, "b.mp3")],
            t,
        );
        let row = vm.row(id(1)).unwrap();
        assert_eq!(row.status(t, false), "−23.4 → ≈ −14.0 LUFS");
        assert_eq!(row.status_tooltip(), Some(ESTIMATE_TOOLTIP));
        assert_eq!(row.hint(), Some((LIMITED_HINT, LIMITED_TOOLTIP)));
    }

    #[test]
    fn normalizing_never_goes_down_and_is_clamped() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        run(
            &mut vm,
            vec![queued(1, "a.wav"), Event::Measuring { id: id(1) }],
            t,
        );
        for p in [50.0, 20.0, f32::NAN, 140.0] {
            vm.apply(
                Event::Normalizing {
                    id: id(1),
                    percent: p,
                },
                t,
            );
        }
        assert_eq!(*state(&vm, 1), RowState::Normalizing { percent: 100.0 });
        assert_eq!(status(&vm, 1, t), "Normalizing 100%");
    }

    #[test]
    fn reduced_motion_shows_an_elapsed_counter() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        run(
            &mut vm,
            vec![queued(1, "long.flac"), Event::Measuring { id: id(1) }],
            t,
        );
        let row = vm.row(id(1)).unwrap();
        assert_eq!(
            row.status(t + Duration::from_millis(400), true),
            "Measuring…"
        );
        assert_eq!(
            row.status(t + Duration::from_secs(3), true),
            "Measuring… 3 s"
        );
        assert_eq!(
            row.status(t + Duration::from_secs(65), true),
            "Measuring… 1:05"
        );
        // With a GPU the spinner moves instead.
        assert_eq!(row.status(t + Duration::from_secs(65), false), "Measuring…");
        assert!(vm.has_elapsed_counters());
    }

    #[test]
    fn each_failure_kind_has_its_message_and_action() {
        let cases = [
            (
                FailureKind::Missing,
                "File was moved or deleted",
                RowAction::Retry,
            ),
            (
                FailureKind::Unreadable,
                "Can't read this file",
                RowAction::Retry,
            ),
            (
                FailureKind::OutputNotWritable,
                "Can't write to output folder",
                RowAction::OpenSettings,
            ),
            (
                FailureKind::DiskFull,
                "Not enough disk space",
                RowAction::Retry,
            ),
            (FailureKind::Other, "Processing failed", RowAction::Retry),
        ];
        for (kind, message, action) in cases {
            let mut vm = ViewModel::new();
            let t = Instant::now();
            run(
                &mut vm,
                vec![
                    queued(1, "x.wav"),
                    Event::Measuring { id: id(1) },
                    Event::Failed {
                        id: id(1),
                        kind,
                        detail: "[in#0] Invalid data found".into(),
                    },
                ],
                t,
            );
            let row = vm.row(id(1)).unwrap();
            assert_eq!(row.tone(), Tone::Danger, "{kind:?}");
            assert_eq!(row.status(t, false), message);
            assert_eq!(row.detail(), Some("[in#0] Invalid data found"));
            assert_eq!(
                row.actions(false),
                vec![(RowAction::Details, true), (action, true)],
                "{kind:?}"
            );
            assert!(!row.details_open);
            vm.toggle_details(id(1));
            assert!(vm.row(id(1)).unwrap().details_open);
        }
    }

    #[test]
    fn cancelled_and_skipped_are_neutral() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        run(
            &mut vm,
            vec![
                queued(1, "a.wav"),
                queued(2, "b.wav"),
                Event::Cancelled { id: id(1) },
                Event::Measuring { id: id(2) },
                Event::Skipped {
                    id: id(2),
                    reason: "/music/b_normalized.wav already exists".into(),
                },
            ],
            t,
        );
        let a = vm.row(id(1)).unwrap();
        assert_eq!(a.tone(), Tone::Neutral);
        assert_eq!(a.status(t, false), "Cancelled");
        assert_eq!(a.actions(false), vec![(RowAction::Retry, true)]);
        let b = vm.row(id(2)).unwrap();
        assert_eq!(b.tone(), Tone::Neutral);
        assert_eq!(b.status(t, false), "Skipped");
        assert_eq!(b.subtitle(), "/music/b_normalized.wav already exists");
        assert!(b.actions(false).is_empty());
    }

    #[test]
    fn retry_reuses_the_row_and_starts_over() {
        let mut vm = ViewModel::new();
        let t0 = Instant::now();
        run(
            &mut vm,
            vec![
                queued(1, "a.wav"),
                queued(2, "b.wav"),
                Event::Measuring { id: id(1) },
                Event::Failed {
                    id: id(1),
                    kind: FailureKind::Missing,
                    detail: "gone".into(),
                },
            ],
            t0,
        );
        vm.toggle_details(id(1));
        let t1 = t0 + Duration::from_secs(5);
        // Queue::retry sends Queued again for the same id.
        run(&mut vm, vec![queued(1, "a.wav")], t1);
        assert_eq!(vm.rows().len(), 2);
        assert_eq!(vm.rows()[0].id, id(1), "keeps its place");
        let row = vm.row(id(1)).unwrap();
        assert_eq!(row.state, RowState::Waiting);
        assert!(!row.details_open);
        assert_eq!(row.since, t1);
        run(
            &mut vm,
            vec![Event::Measuring { id: id(1) }, done(1, false, false)],
            t1,
        );
        assert!(matches!(state(&vm, 1), RowState::Done(_)));
    }

    #[test]
    fn duplicates_highlight_the_existing_row() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        run(&mut vm, vec![queued(1, "a.wav"), queued(2, "b.wav")], t);
        let effect = vm.apply(Event::Highlight { id: id(2) }, t);
        assert_eq!(
            effect,
            Some(Effect::Highlight {
                id: id(2),
                index: 1,
                generation: 1
            })
        );
        assert!(vm.row(id(2)).unwrap().highlighted);
        // A second highlight before the first timer ends: only the latest
        // timer may end it.
        let effect = vm.apply(Event::Highlight { id: id(2) }, t);
        assert_eq!(
            effect,
            Some(Effect::Highlight {
                id: id(2),
                index: 1,
                generation: 2
            })
        );
        assert!(!vm.end_highlight(id(2), 1));
        assert!(vm.row(id(2)).unwrap().highlighted);
        assert!(vm.end_highlight(id(2), 2));
        assert!(!vm.row(id(2)).unwrap().highlighted);
        // A highlight for a row that is gone does nothing.
        assert_eq!(vm.apply(Event::Highlight { id: id(9) }, t), None);
    }

    #[test]
    fn clear_removes_finished_rows_only() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        run(
            &mut vm,
            vec![
                queued(1, "a.wav"),
                queued(2, "b.wav"),
                queued(3, "c.wav"),
                Event::Measuring { id: id(1) },
                done(1, false, false),
                Event::Cancelled { id: id(3) },
            ],
            t,
        );
        assert!(vm.can_clear_completed());
        assert!(vm.can_cancel_all());
        vm.apply(
            Event::Cleared {
                ids: vec![id(1), id(3)],
            },
            t,
        );
        assert_eq!(vm.rows().len(), 1);
        assert_eq!(vm.rows()[0].id, id(2));
        assert!(!vm.can_clear_completed());
        // Late events for cleared rows are ignored.
        vm.apply(Event::Measuring { id: id(1) }, t);
        assert!(vm.row(id(1)).is_none());
        // The last output folder stays, for "Open output folder".
        assert_eq!(vm.last_output_folder(), Some(Path::new("/music/out")));
    }

    #[test]
    fn engine_broken_disables_retry_and_reports_once() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        let effects = run(
            &mut vm,
            vec![
                queued(1, "a.wav"),
                queued(2, "b.wav"),
                Event::Measuring { id: id(1) },
                Event::EngineBroken {
                    detail: "could not start the engine".into(),
                },
                Event::Failed {
                    id: id(1),
                    kind: FailureKind::Other,
                    detail: "The audio engine is broken: could not start the engine".into(),
                },
                Event::Summary(Summary {
                    total: 2,
                    failed: 1,
                    waiting: 1,
                    ..Summary::default()
                }),
            ],
            t,
        );
        assert_eq!(effects, vec![Effect::EngineBroken]);
        assert_eq!(vm.engine_broken(), Some("could not start the engine"));
        // The rows stay visible; the held-back row keeps waiting.
        assert_eq!(vm.rows().len(), 2);
        assert_eq!(*state(&vm, 2), RowState::Waiting);
        let failed = vm.row(id(1)).unwrap();
        assert_eq!(failed.status(t, false), "Processing failed");
        assert_eq!(
            failed.actions(true),
            vec![(RowAction::Details, true), (RowAction::Retry, false)]
        );
        assert_eq!(vm.summary_text(), "0 of 2 done, 1 failed");
    }

    #[test]
    fn batch_finished_carries_the_summary() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        let s = summary(5, 3, 1);
        let effects = run(
            &mut vm,
            vec![queued(1, "a.wav"), Event::BatchFinished { summary: s }],
            t,
        );
        assert_eq!(effects, vec![Effect::BatchFinished(s)]);
        assert_eq!(vm.summary_text(), "3 of 5 done, 1 failed");
    }

    #[test]
    fn closing_asks_only_for_rows_that_can_still_run() {
        let s = Summary {
            total: 4,
            failed: 1,
            waiting: 3,
            ..Summary::default()
        };
        assert_eq!(rows_still_to_run(&s, false), 3);
        // The broken engine holds the waiting rows back: nothing to lose.
        assert_eq!(rows_still_to_run(&s, true), 0);
        let running = Summary { active: 1, ..s };
        assert_eq!(rows_still_to_run(&running, true), 1);
        assert_eq!(rows_still_to_run(&running, false), 4);
    }

    #[test]
    fn batch_notifications() {
        let s = Summary {
            total: 5,
            done: 4,
            failed: 1,
            ..Summary::default()
        };
        assert_eq!(
            batch_notification(&s, true, false, false, false),
            Some(("Loudnorm", "4 of 5 done, 1 failed".to_owned()))
        );
        // Not when switched off, in front, after a broken engine (D-41),
        // while closing, or for an empty queue.
        assert_eq!(batch_notification(&s, false, false, false, false), None);
        assert_eq!(batch_notification(&s, true, true, false, false), None);
        assert_eq!(batch_notification(&s, true, false, true, false), None);
        assert_eq!(batch_notification(&s, true, false, false, true), None);
        assert_eq!(
            batch_notification(&Summary::default(), true, false, false, false),
            None
        );
    }

    /// D-41: a `BatchFinished` right after `EngineBroken` (nothing was
    /// waiting) leaves the view model broken, so the app sends nothing.
    #[test]
    fn no_notification_after_the_engine_broke() {
        let mut vm = ViewModel::new();
        let now = Instant::now();
        let effects = run(
            &mut vm,
            vec![
                queued(1, "a.wav"),
                Event::Measuring { id: id(1) },
                Event::EngineBroken {
                    detail: "ffmpeg crashed".into(),
                },
                Event::Failed {
                    id: id(1),
                    kind: FailureKind::Other,
                    detail: "The audio engine is broken".into(),
                },
                Event::BatchFinished {
                    summary: summary(1, 0, 1),
                },
            ],
            now,
        );
        assert!(effects.contains(&Effect::EngineBroken));
        let Some(Effect::BatchFinished(s)) = effects.last() else {
            panic!("{effects:?}")
        };
        let broken = vm.engine_broken().is_some();
        assert!(broken);
        assert_eq!(batch_notification(s, true, false, broken, false), None);
    }

    #[test]
    fn summary_texts() {
        assert_eq!(summary_text(&summary(5, 3, 1)), "3 of 5 done, 1 failed");
        assert_eq!(summary_text(&summary(1, 0, 0)), "0 of 1 done");
        assert_eq!(summary_text(&summary(4, 4, 0)), "4 of 4 done");
        assert_eq!(
            summary_text(&Summary {
                total: 7,
                done: 2,
                failed: 1,
                cancelled: 3,
                skipped: 1,
                ..Summary::default()
            }),
            "2 of 7 done, 1 failed, 3 cancelled, 1 skipped"
        );
        assert_eq!(
            summary_text(&Summary {
                total: 2,
                cancelled: 1,
                skipped: 1,
                ..Summary::default()
            }),
            "0 of 2 done, 1 cancelled, 1 skipped"
        );
        let mut vm = ViewModel::new();
        vm.apply(Event::Summary(summary(5, 3, 1)), Instant::now());
        assert_eq!(vm.summary_text(), "3 of 5 done, 1 failed");
    }

    #[test]
    fn held_rows_wait_for_start() {
        let mut vm = ViewModel::new();
        let t = Instant::now();
        // `Queue::add` returns before the UI sees the `Queued` events.
        vm.mark_held(&[id(1), id(2)]);
        run(&mut vm, vec![queued(1, "a.wav"), queued(2, "b.wav")], t);
        assert!(vm.has_held());
        assert_eq!(status(&vm, 1, t), "Waiting for Start");
        vm.release_held();
        assert!(!vm.has_held());
        assert_eq!(status(&vm, 1, t), "Waiting");
        // A retried row runs at once (D-39), so it is never held.
        vm.mark_held(&[id(2)]);
        run(
            &mut vm,
            vec![Event::Cancelled { id: id(2) }, queued(2, "b.wav")],
            t,
        );
        assert!(!vm.row(id(2)).unwrap().held);
    }

    fn rejection(path: &str, reason: RejectReason) -> Rejection {
        Rejection {
            path: PathBuf::from(path),
            reason,
        }
    }

    #[test]
    fn drop_notices() {
        assert_eq!(drop_notice(&AddResult::default()), None);
        let accepted_only = AddResult {
            accepted: vec![id(1)],
            ..AddResult::default()
        };
        assert_eq!(drop_notice(&accepted_only), None);

        let r = AddResult {
            accepted: vec![id(1)],
            rejected: vec![
                rejection("/d/notes.txt", RejectReason::NotAudio),
                rejection("/d/a folder", RejectReason::Folder),
                rejection("/d/cover.jpg", RejectReason::NotAudio),
            ],
            duplicates: vec![id(4)],
        };
        assert_eq!(
            drop_notice(&r),
            Some(DropNotice {
                title: "3 skipped · 1 already in the queue".into(),
                lines: vec![
                    "Not an audio file: notes.txt, cover.jpg".into(),
                    "Folders can't be added; drop the files inside: a folder".into(),
                ],
            })
        );

        let only_dupes = AddResult {
            duplicates: vec![id(1), id(2)],
            ..AddResult::default()
        };
        assert_eq!(
            drop_notice(&only_dupes),
            Some(DropNotice {
                title: "2 already in the queue".into(),
                lines: vec![],
            })
        );

        let many = AddResult {
            rejected: (0..5)
                .map(|i| rejection(&format!("/d/{i}.txt"), RejectReason::NotAudio))
                .chain([
                    rejection("/d/gone.wav", RejectReason::NotFound),
                    rejection("/d/fifo.wav", RejectReason::NotAFile),
                    rejection("/d/late.wav", RejectReason::ShuttingDown),
                ])
                .collect(),
            ..AddResult::default()
        };
        assert_eq!(
            drop_notice(&many).unwrap().lines,
            vec![
                "Not an audio file: 0.txt, 1.txt, 2.txt and 2 more",
                "File not found: gone.wav",
                "Not a regular file: fifo.wav",
                "The app is closing: late.wav",
            ]
        );
    }

    #[test]
    fn status_lines() {
        let mut s = Settings::default();
        assert_eq!(
            status_line(&s),
            "Target: −14 LUFS (Streaming) · Saving next to the originals"
        );
        s.target = Target::Custom(-18.5);
        s.save_location = SaveLocation::Folder(PathBuf::from("/home/u/Normalized"));
        assert_eq!(
            status_line(&s),
            "Target: −18.5 LUFS (Custom) · Saving to /home/u/Normalized"
        );
        s.target = Target::Broadcast;
        s.output_format = OutputFormat::Lossless;
        assert_eq!(
            status_line(&s),
            "Target: −23 LUFS (Broadcast) · Saving as FLAC to /home/u/Normalized"
        );
        s.target = Target::Podcast;
        s.naming = Naming::OverwriteOriginal;
        s.output_format = OutputFormat::SameAsInput;
        assert_eq!(
            status_line(&s),
            "Target: −16 LUFS (Podcast) · Replacing the originals"
        );
    }

    #[test]
    fn saved_as_previews() {
        let mut s = Settings::default();
        assert_eq!(saved_as_preview(&s), "Saved as: song_normalized.wav");
        s.naming = Naming::Suffix(" (loud)".into());
        assert_eq!(saved_as_preview(&s), "Saved as: song (loud).wav");
        s.output_format = OutputFormat::Lossless;
        assert_eq!(saved_as_preview(&s), "Saved as: song (loud).flac");
        s.naming = Naming::OverwriteOriginal;
        s.output_format = OutputFormat::SameAsInput;
        assert_eq!(saved_as_preview(&s), "Saved as: song.wav, replacing it");
    }

    #[test]
    fn counter_choice_follows_the_naming() {
        let mut s = Settings::default();
        assert_eq!(counter_choice(&s), "Add a number (song_normalized (2).wav)");
        s.naming = Naming::Suffix("_loud".into());
        s.output_format = OutputFormat::Lossless;
        assert_eq!(counter_choice(&s), "Add a number (song_loud (2).flac)");
        s.naming = Naming::OverwriteOriginal;
        assert_eq!(counter_choice(&s), "Add a number (song (2).flac)");
    }

    #[test]
    fn target_choices_round_trip() {
        for (i, t) in [
            Target::Streaming,
            Target::Podcast,
            Target::Broadcast,
            Target::Custom(-20.0),
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(target_index(t), i);
            assert_eq!(target_for_index(i, -20.0), *t);
        }
        assert_eq!(target_label(&Target::Streaming), "−14 LUFS (Streaming)");
        assert!(TARGET_CHOICES[target_index(&Target::Podcast)].contains("−16"));
    }

    #[test]
    fn suffix_problems_follow_the_core_rules() {
        for ok in ["_normalized", " (loud)", "-norm", "_ünï", "_日本"] {
            assert_eq!(suffix_problem(ok), None, "{ok:?}");
        }
        assert_eq!(suffix_problem(""), Some("Enter a suffix"));
        assert_eq!(suffix_problem("   "), Some("Enter a suffix"));
        assert_eq!(
            suffix_problem("a/b"),
            Some("A suffix can't contain / \\ : * ? \" < > |")
        );
        assert_eq!(
            suffix_problem("_x."),
            Some("A suffix can't end with a dot or a space")
        );
        assert_eq!(
            suffix_problem(&"x".repeat(65)),
            Some("A suffix can be 64 characters at most")
        );
        assert_eq!(
            suffix_problem("_\u{202E}x"),
            Some("This suffix has a character that can't be used in file names")
        );
    }

    #[test]
    fn edits_are_sanitized_before_they_are_kept() {
        let s = Settings::default();
        let e = edited(&s, |s| {
            s.target = Target::Custom(-99.0);
            s.true_peak_dbtp = 3.0;
            s.loudness_range = f64::NAN;
            s.naming = Naming::Suffix(String::new());
        });
        assert_eq!(e.target, Target::Custom(-70.0));
        assert_eq!(e.true_peak_dbtp, 0.0);
        assert_eq!(e.loudness_range, 11.0);
        assert_eq!(e.naming, Naming::Suffix("_normalized".into()));
        let e = edited(&s, |s| s.defaults_note_dismissed = true);
        assert!(e.defaults_note_dismissed);
        assert_eq!(
            e,
            Settings {
                defaults_note_dismissed: true,
                ..s
            }
        );
    }

    #[test]
    fn conflict_policy_in_overwrite_mode() {
        let mut s = Settings::default();
        assert!(!conflict_unused(&s));
        assert_eq!(conflict_hint(&s), None);
        s.naming = Naming::OverwriteOriginal;
        assert!(conflict_unused(&s));
        assert!(conflict_hint(&s).unwrap().starts_with("Not used"));
        // Forced FLAC: a non-FLAC original gets a new file next to it,
        // under the conflict policy (core `name_spec`).
        s.output_format = OutputFormat::Lossless;
        assert!(!conflict_unused(&s));
        assert!(conflict_hint(&s).unwrap().contains("not FLAC"));
    }

    #[test]
    fn decimal_comma_is_a_decimal_separator() {
        assert_eq!(normalize_number_text("-18,5"), "-18.5");
        assert_eq!(normalize_number_text("−18,5"), "-18.5");
        assert_eq!(normalize_number_text("-14"), "-14");
        assert_eq!(parse_number(&normalize_number_text("-18,5")), Some(-18.5));
        // Never the thousands-separator reading.
        assert_ne!(parse_number("-18,5"), Some(-185.0));
    }

    #[test]
    fn number_formatting_and_parsing() {
        assert_eq!(format_lufs(-14.0), "−14.0");
        assert_eq!(format_lufs(-23.44), "−23.4");
        assert_eq!(format_lufs(-0.04), "0.0");
        assert_eq!(format_lufs(1.25), "1.2");
        assert_eq!(format_number(-14.0), "−14");
        assert_eq!(format_number(-18.5), "−18.5");
        assert_eq!(parse_number("−18.5"), Some(-18.5));
        assert_eq!(parse_number(" -18,5 "), Some(-18.5));
        assert_eq!(parse_number("-3"), Some(-3.0));
        assert_eq!(parse_number(""), None);
        assert_eq!(parse_number("loud"), None);
        assert_eq!(parse_number("inf"), None);
        assert_eq!(format_elapsed(Duration::from_millis(900)), "0 s");
        assert_eq!(format_elapsed(Duration::from_secs(12)), "12 s");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "1:05");
        assert_eq!(
            format_elapsed(Duration::from_secs(3 * 3600 + 61)),
            "3:01:01"
        );
    }
}
