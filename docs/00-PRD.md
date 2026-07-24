# PRD — Loudnorm: Audio Loudness Normalizer

**Version:** 1.0 · **Stack:** Go + Fyne + bundled FFmpeg · **Platforms:** macOS, Windows, Linux

---

## 1. Product Summary

A lightweight desktop app that normalizes the loudness of audio files to a user-defined LUFS target using EBU R128 two-pass normalization (FFmpeg `loudnorm`). The core promise: **open the app, drop files, get correctly normalized copies with zero configuration.**

### Design principles
1. **Works on first drop.** Every default must produce a sensible, non-destructive result for a user who never opens settings.
2. **Never destructive by default.** Originals are never overwritten unless explicitly enabled.
3. **The app is a wrapper.** All DSP is delegated to a bundled, version-pinned FFmpeg. The app's job is orchestration, queueing, and UX.
4. **Ruthlessly small scope.** No waveform views, no trimming, no metadata editing.

---

## 2. Core User Flow

1. User opens app → sees full-window drop zone with current preset/output path in a status bar.
2. User drags 1–N audio files onto the window.
3. Files are validated, enqueued, and processing starts immediately (default).
4. Each file: pre-flight checks → Pass 1 (analyze) → Pass 2 (apply) → saved to output location.
5. Per-file success rows show measured result and a "reveal in file manager" action.
6. Batch completion fires a native OS notification.

---

## 3. Screens

### 3.1 Main Window — Idle
- Entire window is a drop target: "Drop audio files here" + "or click to browse".
- Bottom status bar: active preset and output path, e.g. `-14 LUFS → alongside originals`.
- Gear icon → Settings.
- One-time dismissible first-run banner explaining defaults.

### 3.2 Main Window — Queue Active
- Drop zone shrinks to a slim strip at top (still droppable).
- Queue list below, one row per file: filename, size/duration, state.
- Aggregate line above list: `3 of 5 done, 1 failed`.
- **Cancel All** during processing; **Clear Completed** and **Open Output Folder** after.

### 3.3 Settings (single screen, no tabs)
| Setting | Control | Default |
|---|---|---|
| Loudness target | Preset dropdown: Streaming −14 / Podcast −16 / Broadcast −23 / Custom | Streaming −14 |
| Custom LUFS | Number field (shown only for Custom) | — |
| True peak ceiling | Number field, inside "Advanced" expander | −1.0 dBTP |
| Loudness range (LRA) | Number field, inside "Advanced" expander | 11 |
| Output location | Radio: alongside original / fixed directory (+ path picker) | Alongside |
| Filename handling | Suffix pattern vs overwrite-original (warning) | Suffix `_normalized` |
| Conflict rule | Rename with counter / overwrite / skip | Rename with counter |
| Output format | Same as input / force WAV / force FLAC | Same as input |
| Process on drop | Toggle | On |
| Notify on complete | Toggle | On |

Settings persist immediately on change (no Save button).

---

## 4. Queue Row States

| State | Visual | Details |
|---|---|---|
| Queued | Dimmed, "waiting" | |
| Analyzing | Spinner, "Pass 1: measuring loudness" | Distinguish passes so long files don't look hung |
| Normalizing | Progress bar, "Pass 2" | Real % from ffmpeg time progress |
| Success | Green check, `−23.4 → −14.0 LUFS`, folder icon | Folder icon reveals file in Finder/Explorer/file manager |
| Failed | Red icon, short human message, Details expander (raw stderr), Retry button | |
| Cancelled | Neutral styling (not red), Retry button | |

A failed file **never blocks the queue** — processing continues past failures.

---

## 5. Defaults (authoritative)

- Target: **−14 LUFS**, true peak **−1.0 dBTP**, LRA **11**
- Mode: **two-pass linear** normalization (not user-facing)
- Output: **alongside original**, suffix **`_normalized`**, conflicts **rename with counter**
- Format: **same as input**; for lossy inputs, match input bitrate on re-encode
- Process on drop: **on** · Continue past failures: **always** · Completion notification: **on**

---

## 6. Config File

Location: `os.UserConfigDir()` + `/loudnorm/config.json`.

```json
{
  "version": 1,
  "loudness": {
    "preset": "streaming",
    "target_lufs": -14.0,
    "true_peak_dbtp": -1.0,
    "lra": 11.0
  },
  "output": {
    "mode": "alongside",
    "directory": "",
    "filename_suffix": "_normalized",
    "conflict_rule": "rename_counter",
    "format": "same_as_input"
  },
  "behavior": {
    "process_on_drop": true,
    "notify_on_complete": true
  },
  "ui": {
    "first_run_banner_dismissed": false
  }
}
```

Rules: `version` field from day one. Missing/corrupt file → regenerate defaults silently. Writes are atomic (temp file + rename). Store both `preset` and `target_lufs`; "custom" means the number was hand-edited.

---

## 7. Error Taxonomy

| Code | Detection | User message | Action |
|---|---|---|---|
| `unsupported_format` | stderr "Invalid data found" / no audio stream | Not a supported audio file | Remove row |
| `file_missing` | Pre-flight stat | File was moved or deleted | Retry |
| `file_unreadable` | Permission error | Can't read this file | Retry |
| `output_unwritable` | Pre-flight write test | Can't write to output folder | Open Settings |
| `disk_full` | stderr "No space left" | Not enough disk space | Retry |
| `ffmpeg_missing` | exec fails | App-level: reinstall app | — |
| `cancelled` | Context cancelled | Cancelled (neutral) | Retry |
| `unknown` | Anything else | Processing failed | Retry + Details |

Pre-flight checks run **before** spawning ffmpeg. Raw stderr is always retained for the Details expander.

Additional cases: non-audio drop → toast, not enqueued. Duplicate path → ignored (flash existing row). Quit mid-processing → confirmation dialog.

---

## 8. Concurrency Model

- Worker pool: `min(runtime.NumCPU()/2, 4)` workers, one ffmpeg process each. Not user-configurable in v1.
- Single `chan Job` feeds the pool. Each job carries a `context.Context` derived from an app-level parent: Cancel All = one cancel; per-row cancel kills that job's ffmpeg.
- State changes flow over a results channel consumed only by the UI goroutine ("events up, state down").
- Both passes run inside the same worker; passes are never split across workers.
- New drops during processing append to the channel. Duplicate detection = map of absolute paths at enqueue.

---

## 9. FFmpeg Integration

- Bundle a **static, version-pinned ffmpeg** per platform inside the app bundle (~25 MB). Resolve its path relative to the executable — never PATH.
- Sources: BtbN builds (Windows/Linux), evermeet.cx / osxexperts (macOS). LGPL build + `exec.Command` invocation keeps licensing clean.
- Pass 1 emits measurements as a JSON block mixed into stderr log noise — parse by extracting the **last `{...}` block**. stderr capture is load-bearing.

---

## 10. Distribution

- **macOS:** Developer account ($99/yr). Sign the .app **and the nested ffmpeg binary**, notarize with `notarytool`, staple, ship .dmg. Universal binary via `lipo`.
- **Windows:** Plain .exe (SmartScreen warning acceptable for v1). Later: Azure Trusted Signing, Inno Setup, winget.
- **Linux:** AppImage. Tarball as fallback. Flatpak only on demand.
- **CI:** Three native GitHub Actions runners (macos/windows/ubuntu) — avoids Fyne CGo cross-compilation. Tag push → build → GitHub Release artifacts.

---

## 11. Out of Scope (v1)

Waveform visualization · trimming/editing · metadata editing · watch folders · CLI mode · configurable worker count · per-file target overrides · audio preview/playback.

---

## 12. Build Order

1. `config` package (Module 2)
2. FFmpeg runner + pass-1 parsing (Module 3)
3. `normalize` two-pass pipeline (Module 4)
4. `queue` worker pool (Module 5)
5. Fyne UI (Module 6)
6. Error polish + notifications (Module 7)
7. Packaging + CI (Module 8)

Everything before Module 6 is testable without a UI.
