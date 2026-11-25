# GPUI spike: manual checklist

Run this on your **Mac**, your **Windows 11 VM**, and your **Linux desktop**. On Linux, **Wayland is the primary result (D-21)**: run every step in your normal Wayland session (GNOME or KDE), then an X11 session if you can. Wayland forbids synthetic cross-app drags, so the real file-manager drag of non-Latin names on GNOME/KDE Wayland (steps 5–6) can only be done by you. The agent covered weston and Thunar; see `RESULTS.md`. It checks what an agent cannot: real file-manager drops, Reveal, notifications, the close prompt, and the settings controls.

For each step, tick **Pass** or **Fail** in its table and save a screenshot under the name given. Put the screenshots in `spikes/gpui-shell/screenshots/<os>/`, or attach them to the PR. If a step fails, write one line about what you saw.

The spike fakes the processing. No audio is read or written, so any small file works as test input.

---

## 0. Get the builds

Download the artifacts from the green `spike.yml` run linked in the PR:

| OS | Artifact | File |
|---|---|---|
| macOS (Apple silicon) | `spike-macos` | `Loudnorm GPUI Spike_0.1.0_aarch64.dmg` |
| Windows 11 x64 | `spike-windows` | `loudnorm-gpui-spike_0.1.0_x64-setup.exe` |
| Linux x64 | `spike-linux` | `loudnorm-gpui-spike_0.1.0_amd64.deb`, `loudnorm-gpui-spike_0.1.0_x86_64.AppImage` |

GitHub delivers each artifact as a `.zip`; unzip it first.

## 1. Make the test files

Create a folder named `loudnorm test` on the Desktop with these files (contents don't matter):

- `tést 音楽 file (1).wav`
- `Ünïcödé — 日本語 mix.flac`
- `привет мир.ogg`
- `space & quote's [x].mp3`
- `broken recording.wav` (the spike always fails files named "broken")
- `notes.txt` (should be rejected)
- a sub-folder `a folder` (should be rejected)

macOS / Linux:

```sh
d="$HOME/Desktop/loudnorm test"; mkdir -p "$d/a folder"; cd "$d"
for f in "tést 音楽 file (1).wav" "Ünïcödé — 日本語 mix.flac" "привет мир.ogg" "space & quote's [x].mp3" "broken recording.wav" "notes.txt"; do echo x > "$f"; done
```

Windows (PowerShell):

```powershell
$d = "$env:USERPROFILE\Desktop\loudnorm test"; New-Item -ItemType Directory -Force "$d\a folder" | Out-Null
"tést 音楽 file (1).wav","Ünïcödé — 日本語 mix.flac","привет мир.ogg","space & quote's [x].mp3","broken recording.wav","notes.txt" | ForEach-Object { Set-Content -LiteralPath "$d\$_" -Value x }
```

## 2. Install (unsigned app workaround, D-10)

**macOS.** Open the `.dmg` and drag **Loudnorm GPUI Spike** to Applications. The app is not notarized. Either:
- macOS 14: right-click the app, choose **Open**, then **Open** again.
- macOS 15 and later: open it once, then go to **System Settings → Privacy & Security** and click **Open Anyway**.
- Or in Terminal: `xattr -dr com.apple.quarantine "/Applications/Loudnorm GPUI Spike.app"`

**Windows.** Run the `-setup.exe`. When SmartScreen shows "Windows protected your PC", click **More info**, then **Run anyway**. It installs for the current user, with no admin prompt, and adds a Start-menu shortcut.

**Linux.**
- Ubuntu/Debian: `sudo apt install ./loudnorm-gpui-spike_0.1.0_amd64.deb`, then start **Loudnorm GPUI Spike** from the app menu, or run `loudnorm-gpui-spike`.
- Any distro: `chmod +x loudnorm-gpui-spike_*.AppImage && ./loudnorm-gpui-spike_*.AppImage`. On Ubuntu 24.04 this needs `sudo apt install libfuse2t64`, or run it with `--appimage-extract-and-run`.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Installs and starts after the workaround | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot | `01-install.png` | `01-install.png` | `01-install.png` | `01-install.png` |

## 3. First look

The window opens with:
- a title bar you can drag, and whose close button works (you test the close prompt in step 11)
- a large "Drop audio files here" area
- a status line reading **Target: −14 LUFS · Saving next to originals**
- below it, **Engine: ffmpeg version 0.0-loudnorm-spike-placeholder (…)**. This proves the bundled sidecar was found inside the installed app. "Engine: missing" is a **Fail**.
- a **Renderer: …** line. Write down what it says.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| All of the above shown | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Renderer line says | | | | |
| Screenshot | `02-idle.png` | `02-idle.png` | `02-idle.png` | `02-idle.png` |

## 4. Theme follows the system

With the app open, switch the system between light and dark mode:
- macOS: System Settings → Appearance
- Windows: Settings → Personalization → Colors
- GNOME: Settings → Appearance
- KDE: Global Theme

The app should follow without a restart.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Follows light → dark → light | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (dark) | `03-dark.png` | `03-dark.png` | `03-dark.png` | `03-dark.png` |

## 5. Hover while dragging

From Finder, Explorer, or Files (GNOME) / Dolphin (KDE), select the six files and the folder from step 1. Drag them over the window **without releasing**:
- The whole window gets a coloured border while the drag is anywhere over it.
- The drop area also tints when you are over it.
- Drag back out of the window: both highlights disappear.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Hover highlight on, then off | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot or phone photo mid-drag | `04-hover.png` | `04-hover.png` | `04-hover.png` | `04-hover.png` |

## 6. Drop: real paths, non-Latin names

Release the drag from step 5 over the window. Expect:
- **5 rows**, one per audio file. `notes.txt` and `a folder` are not added.
- A notice: "2 skipped (folders or not audio)".
- Each row shows the exact file name, including `tést 音楽 file (1).wav`, `Ünïcödé — 日本語 mix.flac`, `привет мир.ogg` and `space & quote's [x].mp3`, plus the full path below it. Compare these with the file manager character by character: no `%20`, no `?`, no boxes.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| 5 rows, 2 rejected, names and paths exact | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot | `05-dropped.png` | `05-dropped.png` | `05-dropped.png` | `05-dropped.png` |

## 7. Row states

Watch the rows for about 10 seconds. Two run at a time:
- **Waiting:** dimmed.
- **Measuring:** a spinner and "Measuring loudness…".
- **Normalizing:** a progress bar and a percentage that climbs.
- **Done:** "Done · −xx.x LUFS → −14.x LUFS" and a **Reveal** button.
- **Failed:** `broken recording.wav` (and the 4th file) show "Failed · Can't read this file", with **Details** and **Retry**. Click **Details** to see monospace technical text that includes the file's full path. Click **Hide details** to hide it.
- **Retry** on a failed row: it goes back to Waiting and then finishes as Done.
- The summary line counts as you go, for example "3 of 5 done, 2 failed".

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Every state seen, details and retry work | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (mixed states) | `06-states.png` | `06-states.png` | `06-states.png` | `06-states.png` |

## 8. Batch actions and duplicates

1. Drop the same files again while rows are still running. No new rows appear, the existing rows flash, and the notice says "… already in the queue".
2. Drop new files and click **Cancel all** while they run. The unfinished rows show **Cancelled** in neutral grey, not red. **Retry** on a cancelled row works.
3. **Clear completed** removes only the Done rows.
4. **Open output folder** opens the `loudnorm test` folder in the file manager.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| 1–4 behave as described | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (cancelled rows) | `07-cancelled.png` | `07-cancelled.png` | `07-cancelled.png` | `07-cancelled.png` |

## 9. Reveal selects the exact file

On the Done row for `tést 音楽 file (1).wav`, click **Reveal**. The file manager should open the `loudnorm test` folder with **that file selected**.

On Linux, GPUI reveals through the XDG desktop portal (`OpenURI.OpenDirectory`). GNOME Files and Dolphin then select the file. If the portal is missing, it falls back to opening the folder with nothing selected. Write down which happened.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Folder opens with the exact file selected | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| File manager used | Finder | Explorer | | |
| Screenshot | `08-reveal.png` | `08-reveal.png` | `08-reveal.png` | `08-reveal.png` |

## 10. Browse, and the notification while unfocused

1. Click the drop area. The native file picker opens. Pick two of the test files: two rows are added. On Linux, the picker comes from the XDG desktop portal.
2. Drop the test files again after **Clear completed**, then **immediately click another app** so Loudnorm loses focus. When the batch ends (about 10 s), an OS notification titled **"Batch finished"** should appear, for example "4 of 5 done, 1 failed".
   - macOS may first ask to allow notifications. Allow them, then repeat.
   - Windows: it appears from "Loudnorm GPUI Spike" when the app was started from the Start-menu shortcut that the installer created.
3. Repeat but **keep the window focused**. No notification should appear.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Picker adds files | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Notification only when unfocused | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (notification) | `09-notification.png` | `09-notification.png` | `09-notification.png` | `09-notification.png` |

## 11. Close confirmation

1. Drop files, and while rows are still running, close the window with the title-bar close button.
2. A prompt appears: "Files are still processing", with **Cancel files and close** and **Keep working**. Choose **Keep working**: the window stays and the rows keep going.
3. Close again and choose **Cancel files and close**: the app exits.
4. Start it again, drop files, and quit with the keyboard: **Cmd+Q** (Mac), **Alt+F4** or **Ctrl+Q** (Windows/Linux). The same prompt should appear.
5. With nothing running, closing the window quits at once with no prompt.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Prompt on close while busy; both answers work | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Keyboard quit also prompts | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (prompt) | `10-close-prompt.png` | `10-close-prompt.png` | `10-close-prompt.png` | `10-close-prompt.png` |

## 12. Settings controls (gpui-component)

Click **Settings** in the title bar. It is one screen, with no tabs and no Save button.
1. **Loudness target** select: choose **Podcast (−16 LUFS)**, then **Back**. The status line now reads "Target: −16 LUFS".
2. Choose **Custom**. In **Custom target (LUFS)**, type `-18.5`, or use the ▲/▼ stepper. The status line follows. Values outside −70…−5 are clamped.
3. **Notify when batch completes** toggle: turn it off and repeat step 10.2. No notification should appear.
4. Quit and start again: everything is back to the defaults (memory only, by design).

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Select, number input and toggle all work | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Typing works, including your keyboard layout or IME | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot | `11-settings.png` | `11-settings.png` | `11-settings.png` | `11-settings.png` |

## 13. Idle cost

Leave the app idle with no rows for 1 minute. Read its CPU usage in Activity Monitor, Task Manager or `top`. Expect about 0 %.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Idle CPU % | | | | |
| Memory | | | | |

---

## Summary for the lead

| §1a criterion | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| 1. Drop delivers correct paths (non-Latin), hover shows | | | | |
| 2. Reveal selects file; notification; close prompt | | | | |
| 4. Package installs with the sidecar (Engine line OK) | | | | |
| 5. Idle CPU near zero | | | | |

Notes:
