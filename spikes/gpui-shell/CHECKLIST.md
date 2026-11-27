# GPUI spike: manual checklist

Run this on your **Mac**, your **Windows 11 VM** and your **Linux desktop**. On Linux, **Wayland is the primary result (D-21)**: run every step in your normal Wayland session, then fill the X11 column as described in step 2.

The checklist covers what an agent cannot check: real file-manager drops on your desktops, Reveal, notifications, the close prompt, keyboard layouts and input methods. The agent's own results are in [`RESULTS.md`](RESULTS.md).

**How to record results**
- Tick **Pass** or **Fail** in each table.
- Save screenshots as `stepNN-<os>.png`, for example `step06-mac.png`, and attach them to the PR, or put them in `spikes/gpui-shell/screenshots/`.
- Where a step asks for **log lines**, run the app from a terminal (step 3) and paste the lines it names. Log lines are more reliable than comparing names by eye.
- If something fails, add one line saying what you saw, and paste any `LOG …`, `NOTIFY …` or `STARTUP_FAILED …` lines.

The spike fakes the processing. No audio is read or written, so any small file works as test input. Only files whose name contains **`broken`** fail, by design.

---

## 0. Get the builds

Use run 3 of `spike.yml`: **https://github.com/danshtu/loudnorm/actions/runs/45721134408** (tag `spike-run-3`). The artifacts there expire on **2026-12-09** (14 days after the run; ask the lead for a re-run if they have expired). On the run page, scroll to "Artifacts" and download:

> **Not yet in these builds:** the reduced-motion mode for machines without a GPU, and the "1/2 · Measuring…" / "2/2 · Normalizing" step text in steps 3, 7 and 14 (added after run 3). Run 3's packages still show a spinner with "Measuring loudness…" and "Normalizing NN%". To test the new behaviour, ask for a new `spike.yml` run first and use its artifacts.

| OS | Artifact (zip) | File inside |
|---|---|---|
| macOS (Apple silicon) | `spike-macos` | `packages/Loudnorm GPUI Spike_0.1.0_aarch64.dmg` |
| Windows 11 x64 | `spike-windows` | `packages/loudnorm-gpui-spike_0.1.0_x64-setup.exe` |
| Linux x64 | `spike-linux` | `packages/loudnorm-gpui-spike_0.1.0_amd64.deb`, `packages/loudnorm-gpui-spike_0.1.0_x86_64.AppImage` |

## 1. Make the test files

Create two folders on the Desktop.

**Set A**, `loudnorm test`:
- `tést 音楽 file (1).wav`
- `Ünïcödé — 日本語 mix.flac`
- `привет мир.ogg`
- `space & quote's [x].mp3`
- `broken.wav`
- `notes.txt` (should be rejected)
- a sub-folder `a folder` (should be rejected)

**Set B**, `loudnorm test B`: `second ü.wav`, `second 二.mp3` and `second three.flac` (for step 8), plus `browse one.wav` and `browse 二.ogg` (for step 10).

macOS / Linux:

```sh
d="$HOME/Desktop/loudnorm test"; mkdir -p "$d/a folder"
for f in "tést 音楽 file (1).wav" "Ünïcödé — 日本語 mix.flac" "привет мир.ogg" "space & quote's [x].mp3" "broken.wav" "notes.txt"; do echo x > "$d/$f"; done
b="$HOME/Desktop/loudnorm test B"; mkdir -p "$b"
for f in "second ü.wav" "second 二.mp3" "second three.flac" "browse one.wav" "browse 二.ogg"; do echo x > "$b/$f"; done
```

Windows (PowerShell):

```powershell
$d = "$env:USERPROFILE\Desktop\loudnorm test"; New-Item -ItemType Directory -Force "$d\a folder" | Out-Null
"tést 音楽 file (1).wav","Ünïcödé — 日本語 mix.flac","привет мир.ogg","space & quote's [x].mp3","broken.wav","notes.txt" | ForEach-Object { Set-Content -LiteralPath "$d\$_" -Value x }
$b = "$env:USERPROFILE\Desktop\loudnorm test B"; New-Item -ItemType Directory -Force $b | Out-Null
"second ü.wav","second 二.mp3","second three.flac","browse one.wav","browse 二.ogg" | ForEach-Object { Set-Content -LiteralPath "$b\$_" -Value x }
```

## 2. Install (unsigned app workaround, D-10)

**macOS.**
1. Open the `.dmg` and drag **Loudnorm GPUI Spike** to Applications.
2. In Terminal, remove the download quarantine (the app is ad-hoc signed, not notarized):
   ```sh
   xattr -dr com.apple.quarantine "/Applications/Loudnorm GPUI Spike.app"
   ```
   If you skip this: on macOS 14, right-click → **Open**; on macOS 15 and later, open it once, then **System Settings → Privacy & Security → Open Anyway**.

**Windows.**
1. Run `loudnorm-gpui-spike_0.1.0_x64-setup.exe`. SmartScreen shows "Windows protected your PC": click **More info**, then **Run anyway**.
2. It installs per user (no admin) to `%LOCALAPPDATA%\Loudnorm GPUI Spike` and creates a **Start-menu shortcut**. Notifications need an app identity. The shortcut carries it, and the app also sets it itself (GPUI registers it on the first notification), so starting from the shortcut or from the terminal in step 3 both work.
3. Turn **Do Not Disturb** (Focus) **off** for the notification step.

**Linux.**
1. Check your session type: `echo $XDG_SESSION_TYPE`. It should print `wayland`; write down what it prints.
2. Install:
   - Ubuntu/Debian: `sudo apt install ./loudnorm-gpui-spike_0.1.0_amd64.deb`, then run `loudnorm-gpui-spike`.
   - Arch, Fedora or any other distro: use the AppImage. Run `chmod +x loudnorm-gpui-spike_0.1.0_x86_64.AppImage`, then `./loudnorm-gpui-spike_0.1.0_x86_64.AppImage`. This needs FUSE 2 (Arch `sudo pacman -S fuse2`, Fedora `sudo dnf install fuse`, Ubuntu 24.04 `sudo apt install libfuse2t64`). Without FUSE, add `--appimage-extract-and-run`.
3. **X11 column on a Wayland desktop:** start the app with `env -u WAYLAND_DISPLAY loudnorm-gpui-spike` (or the AppImage path). It then uses X11 through XWayland, and its first log line says `STARTUP backend=x11`. If you also have a real X11 session (log out, choose "GNOME on Xorg" or "Plasma (X11)"), prefer that, and write down which you used.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Installs and starts | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| `$XDG_SESSION_TYPE` / how X11 was run | — | — | | |
| Screenshot | `step02-mac.png` | `step02-win.png` | `step02-wayland.png` | `step02-x11.png` |

## 3. First look, with the log running

Start the app **from a terminal** so its log is captured:
- **macOS:** `"/Applications/Loudnorm GPUI Spike.app/Contents/MacOS/loudnorm-gpui-spike" 2>&1 | tee ~/Desktop/loudnorm-mac.log`
- **Linux:** `loudnorm-gpui-spike 2>&1 | tee ~/loudnorm-linux.log` (or the AppImage path)
- **Windows (PowerShell):**
  ```powershell
  Start-Process "$env:LOCALAPPDATA\Loudnorm GPUI Spike\loudnorm-gpui-spike.exe" -RedirectStandardOutput "$env:USERPROFILE\Desktop\loudnorm-win.log" -RedirectStandardError "$env:USERPROFILE\Desktop\loudnorm-win-err.log"
  ```
  The log is written as the app runs. Open it with Notepad after you close the app.

The window should show:
- A title bar you can drag, with a working close button (the close prompt is step 11).
- A large "Drop audio files here" area.
- The status line **Target: −14 LUFS · Saving next to originals**.
- **Engine: ffmpeg version 0.0-loudnorm-spike-placeholder (…)**. This proves the bundled sidecar was found inside the installed app. "Engine: missing" is a **Fail**.
- **Renderer: …**. Write it down. On a VM without GPU passthrough, Windows shows `Microsoft Basic Render Driver` and Linux shows `llvmpipe`. Both are software renderers, and this answers §1a criterion 3 for your machines.
- With a software renderer, the footer also says **Reduced motion (no GPU)**, and the log shows `UI reduced_motion=true`. With a real GPU it shows neither.

If the app does not open at all, paste the `STARTUP_FAILED …` line. It names the reason: no display server, no GPU/software renderer, or a Wayland compositor without a seat.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| All of the above shown | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Renderer line (criterion 3) | | | | |
| Screenshot | `step03-mac.png` | `step03-win.png` | `step03-wayland.png` | `step03-x11.png` |

## 4. Theme follows the system

With the app open, switch the system between light and dark mode:
- macOS: System Settings → Appearance
- Windows: Settings → Personalization → Colors
- GNOME: Settings → Appearance
- KDE: Global Theme

The app should follow without a restart, and the log shows `APPEARANCE Dark` or `APPEARANCE Light`.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Follows light → dark → light | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (dark) | `step04-mac.png` | `step04-win.png` | `step04-wayland.png` | `step04-x11.png` |

## 5. Hover while dragging

From Finder, Explorer, or Files (GNOME) / Dolphin (KDE), select **everything in set A** (the six files and the folder). Drag it over the window **without releasing**:
- The whole window gets a coloured border while the drag is anywhere over it.
- The drop area also tints when you are over it.
- Drag back out of the window: both highlights disappear.

The log shows `HOVER paths=7`.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Hover highlight on, then off | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot or phone photo mid-drag | `step05-mac.png` | `step05-win.png` | `step05-wayland.png` | `step05-x11.png` |

## 6. Drop: exact paths, non-Latin names

Release the drag from step 5 over the window. Expect:
- **5 rows**: `notes.txt` and `a folder` are not added, and the notice says "2 skipped (folders or not audio)".
- The log has one `DROP path="…" exists=true is_file=…` line per item, and a line `DROP added=5 duplicates=0 rejected=2`.

**Paste all `DROP` lines here.** Every path must be exactly the file's path, including `tést 音楽 file (1).wav`, `Ünïcödé — 日本語 mix.flac`, `привет мир.ogg` and `space & quote's [x].mp3`, with `exists=true`. `exists=false`, `%20` or `?` is a **Fail**.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| 5 added, 2 rejected, every DROP line exact with `exists=true` | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| DROP lines pasted | ☐ | ☐ | ☐ | ☐ |
| Screenshot | `step06-mac.png` | `step06-win.png` | `step06-wayland.png` | `step06-x11.png` |

## 7. Row states

Watch the rows for about 10 seconds. Two run at a time:
- **Waiting:** dimmed.
- **Measuring:** "1/2 · Measuring…".
  - With a GPU there is a spinner next to it.
  - Without a GPU ("Reduced motion" in the footer) there is no spinner. An elapsed-time counter shows instead, for example "1/2 · Measuring… 3 s".
- **Normalizing:** a progress bar and "2/2 · Normalizing NN%". Without a GPU it updates about twice a second instead of smoothly; that is intended.
- **Done:** "Done · −xx.x → −14.x LUFS" and a **Reveal** button.
- **Failed:** only `broken.wav`. It shows "Failed · Can't read this file", with **Details** and **Retry**. **Details** shows monospace technical text that includes the file's path, and **Hide details** hides it again.
- **Retry** on the failed row: it goes back to Waiting, then finishes as Done.
- Before Retry, the summary line reads "4 of 5 done, 1 failed"; after Retry, "5 of 5 done".

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Every state seen; only `broken.wav` fails; details and retry work | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (mixed states) | `step07-mac.png` | `step07-win.png` | `step07-wayland.png` | `step07-x11.png` |

## 8. Batch actions and duplicates

1. **Duplicates.** Drop set A again. No new rows appear, the existing rows flash, the notice says "… already in the queue", and the log shows `DROP added=0 duplicates=5 rejected=2`.
2. **Cancel all.** Click **Clear completed** first. Then drop **set B** and click **Cancel all** at once, while its rows still run. The unfinished rows show **Cancelled** in neutral grey, not red. **Retry** on a cancelled row works.
3. **Clear completed** removes only the Done rows.
4. **Open output folder** opens the folder of the last file in the file manager.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| 1–4 behave as described | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (cancelled rows) | `step08-mac.png` | `step08-win.png` | `step08-wayland.png` | `step08-x11.png` |

## 9. Reveal selects the exact file

On the Done row for `tést 音楽 file (1).wav`, click **Reveal**. The file manager should open the `loudnorm test` folder with **that file selected**.

On Linux, GPUI uses the XDG desktop portal, and GNOME Files and Dolphin select the file. If the folder opens with nothing selected, paste any `LOG … Failed to open with dbus` line: that means the portal is missing.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Folder opens with the exact file selected | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| File manager used | Finder | Explorer | | |
| Screenshot | `step09-mac.png` | `step09-win.png` | `step09-wayland.png` | `step09-x11.png` |

## 10. Browse, and the notification while unfocused

1. **Browse.** Click the drop area. The native file picker opens (on Linux it comes from the portal). Pick `browse one.wav` and `browse 二.ogg` from set B: two rows are added, and the log shows `BROWSE path=…` lines with the exact names.
2. **Unfocused.** Click **Clear completed**, drop set A again, then **immediately click another app** so Loudnorm loses focus. When the batch ends (about 10 s), an OS notification titled **"Batch finished"** should appear, for example "4 of 5 done, 1 failed".
   - The log shows `BATCH finished … window_active=false`, then `NOTIFY via=gpui …`.
   - macOS asks for permission the first time: allow it, then repeat.
3. **Focused.** Click **Clear completed**, drop set A, and **click the Loudnorm window right after dropping**, keeping it in front until the batch ends. No notification should appear, and the log shows `window_active=true`. (A Failed `broken.wav` row is not removed by Clear completed, so it may count as a duplicate. That is fine.)

**If no notification appears in 10.2, report it with the log lines instead of judging it yourself.** Paste the `BATCH …`, `NOTIFY …` and any `LOG … notification` lines.
- Then try the fallback path: quit, start the app with `SPIKE_NOTIFY=notify-rust` set, and repeat 10.2. On Windows, run `$env:SPIKE_NOTIFY="notify-rust"` before `Start-Process`.
- On Windows, check that Do Not Disturb is off.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Picker adds files | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Notification when unfocused (10.2) | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| No notification when focused (10.3) | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (notification) | `step10-mac.png` | `step10-win.png` | `step10-wayland.png` | `step10-x11.png` |

## 11. Close confirmation

1. Drop set A, and while rows are still running, close the window with the title-bar close button.
2. A prompt appears: "Files are still processing" with **Cancel files and close** and **Keep working**. Choose **Keep working**: the window stays and the rows keep going.
3. Close again and choose **Cancel files and close**: the app exits.
4. Start it again, drop files, and quit with the keyboard while rows run: **Cmd+Q** (Mac), **Alt+F4** or **Ctrl+Q** (Windows/Linux). The same prompt should appear.
5. With nothing running, closing the window quits at once with no prompt.

The log shows `CLOSE blocked …`, then `CLOSE prompt answer=…`.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Prompt on close while busy; both answers work | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Keyboard quit also prompts | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot (prompt) | `step11-mac.png` | `step11-win.png` | `step11-wayland.png` | `step11-x11.png` |

## 12. Settings controls (gpui-component)

Click **Settings** in the title bar. It is one screen, with no tabs and no Save button.

1. **Loudness target** select: choose **Podcast (−16 LUFS)**, then **Back**. The status line reads "Target: −16 LUFS".
2. Choose **Custom**, then try the **Custom target (LUFS)** number input:
   - Click **−** and **+** at its sides. They step by 0.5, and the status line follows.
   - Type a value. Use a **dot** for decimals (`-18.5`); a decimal comma (`-18,5`) is not accepted.
   - While you type, the status line shows intermediate values clamped to −70…−5. For example, typing `-1` on the way to `-18.5` briefly shows −5. That is expected.
3. **Notify when batch completes** toggle: turn it off and repeat step 10.2. No notification should appear.
4. Quit and start again: everything is back to the defaults (memory only, by design).

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Select, number input (stepper and typing) and toggle work | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot | `step12-mac.png` | `step12-win.png` | `step12-wayland.png` | `step12-x11.png` |

## 13. Typing: keyboard layouts, dead keys, input method

In Settings, the **Name suffix** field is plain text. Its hint shows the resulting name ("Saved as: song….wav"), and every change logs `SETTING suffix="…" codepoints=[…]`.

1. Clear the field and type `_ünï` **using a dead key or Compose**, not by pasting:
   - macOS: Option+U, then `u` gives ü.
   - Windows: the "US-International" layout, `"` then `u`.
   - Linux: a layout with dead keys (e.g. "English (US, intl., with dead keys)"), or the Compose key.
   - Expected log: `codepoints=[U+005F U+00FC U+006E U+00EF]`. A ü that never appears, or a stray `"`, is a **Fail**.
2. Optional, if you use one: an **input method** (Japanese, Chinese or Korean). Type `日本` and check that the candidate window appears near the field and that committing the text inserts it.
**Paste the last `SETTING suffix` line.**

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Dead key / Compose gives `_ünï` (U+00FC, U+00EF) | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Input method (optional) | ☐ Pass ☐ Fail ☐ n/a | ☐ Pass ☐ Fail ☐ n/a | ☐ Pass ☐ Fail ☐ n/a | ☐ Pass ☐ Fail ☐ n/a |
| Screenshot | `step13-mac.png` | `step13-win.png` | `step13-wayland.png` | `step13-x11.png` |

## 14. Idle cost

Leave the app idle with no rows for 1 minute. Read its CPU usage in Activity Monitor, Task Manager or `top`; expect about 0 %. Then drop files and note the CPU while rows are Measuring or Normalizing.
- Without a GPU, reduced motion keeps this low: about 6 % of a core on X11 and 15 % on Wayland in the agent's tests.
- For comparison, you can start the app with `SPIKE_REDUCED_MOTION=0` to get the full spinner and smooth progress.

| | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| Idle CPU % | | | | |
| CPU % while rows are processing | | | | |
| Memory | | | | |

---

## Summary for the lead

| §1a criterion | Mac | Windows | Linux Wayland | Linux X11 |
|---|---|---|---|---|
| 1. Drop gives exact paths (non-Latin), hover shows (steps 5–6) | | | | |
| 2. Reveal selects the file, notification, close prompt (steps 9–11) | | | | |
| 3. Starts on this machine; renderer line (step 3) | | | | |
| 4. Package installs with the sidecar, Engine line OK (steps 2–3) | | | | |
| 5. Idle CPU near zero (step 14) | | | | |
| Also: theme, settings, typing (steps 4, 12, 13) | | | | |

Notes and pasted log lines:
