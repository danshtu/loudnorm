# Module 6 — The `ui` Package: Fyne Screens

**Goal:** The two screens from PRD §3 wired to the queue manager: drop zone, live queue rows, settings.
**Est. time:** 4–6 hours (the longest module)

---

## Concepts you'll learn
- Fyne containers/layouts and custom widgets
- Marshalling events onto the UI via `fyne.Do` / the event-consumer goroutine
- Reveal-in-file-manager per OS
- Building settings UI bound to your config package

---

## Tasks

### 6.1 State machine for the main window
Two visual modes swapped in a container: **idle** (big drop-zone panel + status bar) and **queue** (slim drop strip + list + aggregate line + action buttons). Switch to queue mode on first successful `Add`; return to idle on Clear Completed when the list empties.

### 6.2 The event consumer
One goroutine owns `manager.Events()`:
```go
go func() {
    for ev := range mgr.Events() {
        fyne.Do(func() { applyEvent(ev) })  // marshal onto UI thread
    }
}()
```
`applyEvent` updates a `map[jobID]*rowState` and refreshes the affected row. Same discipline as Flutter: mutate UI state only on the UI thread.

### 6.3 Queue rows
A custom row widget (or `widget.List` with a template) showing per PRD §4:
- filename + dimmed state text
- Analyzing: `widget.ProgressBarInfinite` + "Pass 1: measuring loudness"
- Normalizing: determinate `widget.ProgressBar` + percent
- Success: check icon, `−23.4 → −14.0 LUFS`, **folder icon button**
- Failed: error icon, human message, "Details" (dialog showing stored stderr, monospace), **Retry**
- Cancelled: neutral text + Retry

Throttle progress repaints — update a row at most ~5×/sec (coalesce in `applyEvent`) or 40 files will hammer the renderer.

### 6.4 Reveal in file manager
`func RevealFile(path string)` with per-OS `exec.Command`:
- macOS: `open -R <path>` (selects the file)
- Windows: `explorer /select,<path>` (note: comma, no space; and explorer's exit code is unreliable — ignore it)
- Linux: try `dbus-send` to `org.freedesktop.FileManager1.ShowItems` (selects the file in most managers), fall back to `xdg-open <dir>`

Put this in a small `platform` helper file with build tags or a switch on `runtime.GOOS`.

### 6.5 Drop + browse
- `SetOnDropped` → `mgr.Add(paths)` → toast (Fyne: brief `widget.PopUp` or a status-bar flash) for rejected/duplicate outcomes.
- "or click to browse" → `dialog.NewFileOpen` with the same extension filter (`storage.NewExtensionFileFilter`). Multi-select: Fyne's file dialog is single-file — loop it or accept single-pick via browse; drag-and-drop is the multi-file path. Note this as a known limitation.

### 6.6 Settings screen
A modal dialog or a second window — dialog is simpler. Controls per PRD §3.3:
- `widget.Select` for preset; selecting Custom reveals a LUFS `widget.Entry` (numeric-validated).
- Advanced expander: `widget.Accordion` holding TP and LRA entries.
- Output mode radio (`widget.RadioGroup`); fixed-dir picker via `dialog.NewFolderOpen`; suffix entry; conflict `Select`; format `Select`.
- Behavior checkboxes.
- Every change → mutate a working copy → `config.Save` immediately → hand the new snapshot to the manager for future enqueues (Module 5.5).
- Validation inline: empty suffix with suffix-mode selected → red hint, don't save until valid.

### 6.7 Status bar, aggregate line, batch actions
- Status bar (idle + queue): `−14 LUFS → alongside originals` derived from config; updates when settings change.
- Aggregate: `3 of 5 done, 1 failed` recomputed in `applyEvent`.
- Cancel All (visible while anything is running) → `mgr.CancelAll()`.
- Clear Completed; Open Output Folder (batch-level) — for alongside mode with mixed source dirs, open the dir of the last success.
- First-run banner with dismiss → writes `first_run_banner_dismissed`.

### 6.8 Quit protection
`w.SetCloseIntercept`: if any job is non-terminal → confirm dialog ("2 files still processing — quit anyway?") → on confirm, `mgr.CancelAll()`, brief wait, `w.Close()`.

---

## ✅ Checkpoint — the full PRD flow works:
- [ ] Drop 5 files (make one a .txt): 4 process, 1 toast-rejected
- [ ] Rows show both passes, live percent, success LUFS numbers
- [ ] Folder icon reveals the exact file on your OS
- [ ] Force a failure (drop a corrupt file; `head -c 1000 /dev/urandom > fake.mp3`): red row, human message, Details shows stderr, Retry works
- [ ] Settings changes persist across app restarts and show in the status bar
- [ ] Quit mid-processing prompts; confirming leaves no partial files

## 🤔 Instructor questions
1. Why throttle progress events in the UI instead of in the queue package? (Or is Module 5's Q3 answer — drop in the queue — actually better? Defend a choice.)
2. What's the failure mode if `applyEvent` runs off the UI thread and *seems* to work on your machine?

## ⚠️ Pitfalls
- Fyne list refresh with per-row custom state is fiddly; if `widget.List` fights you, a `container.NewVBox` of row widgets in a `container.NewVScroll` is fine at ≤ hundreds of rows.
- `explorer /select,` — the comma placement is exact.
- Don't rebuild the whole list on every progress tick; refresh only the changed row.
