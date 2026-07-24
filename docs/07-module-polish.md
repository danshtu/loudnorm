# Module 7 — Polish & Hardening

**Goal:** Notifications, launch-time checks, logging, and a deliberate torture-test pass.
**Est. time:** 2–3 hours

---

## Tasks

### 7.1 Batch-complete notification
Track batch boundaries in the UI's event consumer: a "batch" starts when work begins from idle and ends when no jobs are non-terminal. On batch end (if `notify_on_complete`):
```go
fyne.CurrentApp().SendNotification(&fyne.Notification{
    Title: "Loudnorm", Content: "5 files normalized, 1 failed",
})
```
Only notify if the window isn't focused (Fyne exposes focus via lifecycle events) — notifying while the user is watching is noise.

### 7.2 Launch-time ffmpeg check
On startup, run `Resolve()` + `ffmpeg -version` once. Failure → replace the whole UI with the app-level error state from PRD §7 (`ffmpeg_missing`): message + "Reinstall the app" — no drop zone. This should be near-impossible once bundling lands, which is exactly why it must be loud when it happens.

### 7.3 Logging
A rolling log file next to the config (`loudnorm.log`, `lumberjack` or a simple size-capped writer): startup info (version, OS, ffmpeg version), every job's taxonomy code + first 2 KB of stderr on failure. When a user reports "it failed," this file is your only forensics.

### 7.4 Torture-test checklist — run each, record behavior:
- [ ] 0-byte file with a .wav extension
- [ ] 3-hour file (generate: `ffmpeg -f lavfi -i "sine=440:duration=10800" long.wav`) — progress sane? cancel fast?
- [ ] 40 small files at once — UI responsive during? aggregate correct after?
- [ ] Filename with spaces, unicode (`тест 🎵.wav`), and an apostrophe
- [ ] Read-only output directory (`chmod -w`) → `output_unwritable` *before* processing
- [ ] Fill-disk test if you can safely (small VM) — else at least verify the stderr mapping with a fixture
- [ ] Drop the same file twice mid-batch → duplicate flash
- [ ] Drop a folder → rejected toast
- [ ] Settings open while batch runs → new settings apply only to later drops
- [ ] Kill the app mid-batch (force quit) → relaunch is clean; no stray partials in output dirs
- [ ] Source file on a network share / external drive, if available

Fix what breaks. This list is the difference between "works for me" and stable.

### 7.5 Version stamping
`var version = "dev"` in main, overridden at build: `-ldflags "-X main.version=v0.1.0"`. Show it in the settings dialog footer and the log header. Module 8's CI injects the git tag.

---

## ✅ Checkpoint
- [ ] Every torture-test row has a recorded pass (or a fixed bug)
- [ ] Notification fires only when unfocused, with correct counts
- [ ] Log file exists, rotates, and contains failure stderr

## 🤔 Instructor questions
1. Why check ffmpeg at launch rather than at first job?
2. The 40-file test stutters. Using what you built in Modules 5–6, where do you look first, and how do you tell render-thrash from event-flood?
