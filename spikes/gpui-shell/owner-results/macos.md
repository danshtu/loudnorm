# Owner checklist results: macOS

- **Date:** 2026-11-28
- **Machine:** MacBook Pro, Apple silicon (M5 Pro)
- **Build:** run 3 (`spike-run-3`, run 45721134408), `.dmg`, ad-hoc signed, quarantine removed with `xattr`
- **Tester:** the owner

The user name and a personal music file name are redacted below.

## Summary for the lead

| §1a criterion | macOS |
|---|---|
| 1. Drop gives exact paths (non-Latin), hover shows | **Pass.** All 7 `DROP` lines exact with `exists=true`; `added=5 rejected=2`; duplicates `added=0 duplicates=5`. |
| 2. Reveal selects the file, notification, close prompt | **Pass.** Reveal selected the exact file (owner). Notifications only when unfocused, none when the toggle was off. The close prompt appears while busy. |
| 3. Starts on this machine; renderer line | **Pass.** Metal on Apple silicon (the spike prints `GPU None`; no software renderer). First frame 126–346 ms. |
| 4. Package installs with the sidecar | **Pass.** `ENGINE ok path=…/Loudnorm GPUI Spike.app/Contents/MacOS/ffmpeg`. |
| 5. Idle CPU near zero | **Pass.** 0% idle, up to 10% while processing, about 70 MB RAM, no Energy entries. |
| Also: theme, settings, typing | **Pass.** It follows the system theme live, dark and light. The preset select, the stepper (0.5 steps), typing (clamps to −5 on the way, as expected) and the notify toggle all work. The dead key gives `_ünï` = `[U+005F U+00FC U+006E U+00EF]`. |

## Notes for the real app (not GPUI failures, D-29)

- **Notification permission:** the first notification logged `system notification authorization failed: Notifications are not allowed for this application`; later ones succeeded after permission was granted. The real app must request authorization deliberately and handle a refusal.
- **Monospace font:** `failed to load font … family: "monospace" … no font found`. GPUI on macOS has no generic monospace alias, so use a named font (for example Menlo) for the Details text.
- **Shutdown race:** `LOG ERROR : handling active status change for window …: window not found` at exit is harmless.
- **Confirmed by the owner afterwards:** "Keep working" keeps the window open and the rows keep running, and a live switch to Light mode applies the light theme. Cmd+Q while busy is still unconfirmed; the window close button prompt is confirmed.

## Key log lines

```
START version=0.1.0 os=macos arch=aarch64
FIRST_FRAME_MS=126
ENGINE ok path=/Applications/Loudnorm GPUI Spike.app/Contents/MacOS/ffmpeg version="ffmpeg version 0.0-loudnorm-spike-placeholder (macos aarch64)"
HOVER paths=7
DROP count=7
DROP path="/Users/<user>/Desktop/loudnorm test/a folder" exists=true is_file=false
DROP path="/Users/<user>/Desktop/loudnorm test/broken.wav" exists=true is_file=true
DROP path="/Users/<user>/Desktop/loudnorm test/notes.txt" exists=true is_file=true
DROP path="/Users/<user>/Desktop/loudnorm test/space & quote's [x].mp3" exists=true is_file=true
DROP path="/Users/<user>/Desktop/loudnorm test/tést 音楽 file (1).wav" exists=true is_file=true
DROP path="/Users/<user>/Desktop/loudnorm test/Ünïcödé — 日本語 mix.flac" exists=true is_file=true
DROP path="/Users/<user>/Desktop/loudnorm test/привет мир.ogg" exists=true is_file=true
DROP added=5 duplicates=0 rejected=2
BATCH finished summary="4 of 5 done, 1 failed" window_active=true notify_enabled=true
DROP added=0 duplicates=5 rejected=2
REVEAL path="/Users/<user>/Desktop/loudnorm test/tést 音楽 file (1).wav"
BROWSE path="/Users/<user>/Desktop/loudnorm test B/browse one.wav" exists=true is_file=true
BROWSE path="/Users/<user>/Desktop/loudnorm test B/browse 二.ogg" exists=true is_file=true
BATCH finished summary="6 of 7 done, 1 failed" window_active=false notify_enabled=true
NOTIFY via=gpui reason="default" body="6 of 7 done, 1 failed"
LOG WARN gpui_macos::system_notifications: system notification authorization failed: Notifications are not allowed for this application
BATCH finished summary="4 of 5 done, 1 failed" window_active=false notify_enabled=true
NOTIFY via=gpui reason="default" body="4 of 5 done, 1 failed"
CLOSE blocked pending=5, asking
CLOSE prompt answer=Some(0)
SETTING preset="Podcast (−16 LUFS)"
SETTING custom_lufs=-18.5
SETTING notify=false
BATCH finished summary="4 of 5 done, 1 failed" window_active=false notify_enabled=false
SETTING suffix="_ünï" codepoints=[U+005F U+00FC U+006E U+00EF]
```
