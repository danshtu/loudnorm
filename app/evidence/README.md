# P5 Linux end-to-end evidence

Agent runs of the handoff §3 flow on Linux, 2026-11-28, on an Arch VM with no GPU (Mesa llvmpipe, so the app runs in reduced-motion mode). Each run uses the **packaged AppImage** (`loudnorm_0.1.0_x86_64.AppImage`, extracted, started through its own `AppRun`), throwaway XDG config/data/cache directories, a private D-Bus session with `xdg-desktop-portal` + `xdg-desktop-portal-gtk`, and **Thunar** as the file manager. Every drop is a real pointer drag from Thunar into the app (xdotool moves the X pointer), not a synthetic GPUI event. Home-directory paths in the logs are shown as `~`.

This folder is evidence for the phase 5 review only; it can be dropped before merging.

## `x11/`: X11 (Xvfb, no window manager), scripted

[`app/scripts/linux-x11-e2e.sh`](../scripts/linux-x11-e2e.sh), run on the final code: **29/29 checks pass** ([`checks.txt`](x11/checks.txt)).

| File | Shows |
|---|---|
| `00-idle.png` | First launch: the defaults note, the drop target, the status line |
| `02-drag-hover.png` | Thunar dragging 7 items (5 audio files with non-Latin names and punctuation, `notes.txt`, a folder) over the app: tinted drop target |
| `03-dropped.png` | "2 skipped" notice with the reason per item; 5 rows; the drop target shrinks |
| `05-rows.png` | `broken.wav` (random bytes) failed with "Can't read this file" + Details + Retry; 4 done with before → after LUFS ("≈" for the MP3 estimate, D-34) and Reveal; "4 of 5 done, 1 failed" |
| `06-reveal.png` | Reveal on the WAV row: Thunar opens the folder with exactly `tést 音楽 file (1)_normalized.wav` selected |
| `07-duplicate-highlighted.png` | The same file dropped again: "1 already in the queue", the existing row highlighted, nothing queued |
| `08-close-prompt.png` | Ctrl+Q while a 3-hour file is measuring: "Files are still processing" → Keep working / Cancel files and close |
| `09-kept-working.png` | After Esc (Keep working): still running |
| `app.log` | The app's log: the 7 exact `drop path=` lines, rejections, row results, `reveal`, `close prompt answer=…`, `queue closed, clean=true` |
| `dbus-showitems.txt` | `org.freedesktop.FileManager1.ShowItems` with the exact output URI |
| `remeasured.txt` | Each output re-measured with the bundled ffmpeg: −14.30, −13.95, −14.01, −14.21 LUFS (target −14 ±0.5) |
| `originals-after.txt` | sha256 of every original after the run: all unchanged |

## `wayland/`: Wayland (weston 15 nested in Xvfb), by hand

Thunar and the app both run as Wayland clients (`GDK_BACKEND=wayland`; the app logs `STARTUP backend=wayland (compositor has wl_seat)`). Steps driven with xdotool through weston's seat.

| File | Shows |
|---|---|
| `01-arranged.png` | Both windows moved by dragging their title bars (the app's is client-side) |
| `02-drag-hover.png` | Real Wayland drag of 7 items from Thunar: hover state |
| `03-finished.png` | 4 done (WAV, FLAC, Opus, M4A), `broken.wav` "Can't read this file", "4 of 5 done, 1 failed" |
| `04-reveal.png` | Reveal selects exactly `tést 音楽 file (1)_normalized.wav` in Thunar |
| `05-dark-theme-details.png` | Live switch to dark through the portal's `color-scheme`; Details open in monospace with Copy |
| `06-file-picker.png` | Click on the drop target: the portal file picker with the app's "Add" button |
| `07-close-button-prompt.png` | The window's own × while a file is measuring: the close prompt (dark theme) |
| `08-ctrlq-prompt.png` | Ctrl+Q: the same prompt; Enter → Cancel files and close → app exits, no partial file |
| `09-relaunch-note-gone.png` | Relaunch: the dismissed note stays dismissed (settings persisted) |
| `10-custom-target.png`, `11-custom-typed-then-clamped.png` | Settings: Custom target, typing −18.5, then −99 clamps to −70 on blur; the status line follows |
| `12-overwrite-warning.png` | "Replace the original" asks first with the D-35 text; Esc keeps the suffix |
| `13-back-main.png` | Esc closes Settings |
| `app-session1.log`, `app-session2-relaunch.log` | The app's logs for both sessions |
| `dbus-showitems.txt`, `remeasured.txt`, `originals-after.txt` | Reveal URI; outputs at −14.00, −13.95, −14.01, −13.96 LUFS; originals unchanged |

## `x11-extra/`: the rest of the controls, by hand (X11)

| File | Shows |
|---|---|
| `01-drop-zone-focused.png`, `02-picker-from-keyboard.png` | Tab reaches the drop target; Enter opens the file picker |
| `03-suffix-validation-and-start-off.png` | Empty suffix → "Enter a suffix" (last valid one kept); `_loud` → "Saved as: song_loud.wav"; Start on drop off |
| `04-waiting-for-start.png` | Rows "Waiting for Start" and the Start button |
| `05-row-cancelled-retry.png` | After Start: 3 done with `_loud` names; the long file cancelled from its own row, offering Retry; "3 of 4 done, 1 cancelled" |
| `06-open-output-folder.png` | Open output folder opens the folder of the latest output |
| `07-save-folder-chosen.png` | "In a folder" through the portal folder picker; the status line says "Saving to …"; the next output landed there |
| `app.log` | Start, per-row cancel, retry, cancel all, clear completed, open folder, save folder |

## `startup-guard/`

[`app/scripts/linux-startup-guard-test.sh`](../scripts/linux-startup-guard-test.sh): no display → exit 2, missing Wayland socket → 2, compositor without `wl_seat` → 2, the same with X11 available → X11 fallback, no Vulkan/EGL driver → 3 (instead of a hang). **5/5 pass.**
