# Loudnorm: owner checklist (macOS and Windows)

The phase 5 gate is "the full flow in handoff §3 works by hand on each platform". Agents ran it on Linux, Wayland and X11, with real drags from a file manager (see the PR). This checklist is the same flow on your **Mac** and your **Windows 11 VM**. It is also the first interactive Windows check of GPUI (D-12). The lead decides the gate after you run it.

**How to record results**
- Tick **Pass** or **Fail** in each table, and add one line for anything that surprised you.
- Save screenshots as `stepNN-mac.png` / `stepNN-win.png` and attach them to the PR.
- Start the app from a terminal (step 3) so its log is captured. Where a step names **log lines**, paste them: they are more reliable than comparing names by eye.

This build really processes audio. Every output is a new file next to its original, and originals are never changed unless you turn on "Replace the original" (step 11 only opens that warning and backs out).

---

## 0. Get the builds

Use the green `app-build.yml` run linked in the phase 5 pull request (Actions → "App build", a run started by an `app-build-*` tag). Its artifacts expire 14 days after the run; ask the lead for a new run if they have. On the run page, scroll to **Artifacts** and download:

| OS | Artifact (zip) | File inside |
|---|---|---|
| macOS (Apple silicon) | `app-macos-aarch64-apple-darwin` | `packages/Loudnorm_0.1.0_aarch64.dmg` |
| Windows 11 x64 | `app-windows` | `packages/loudnorm_0.1.0_x64-setup.exe` |

## 1. Install (unsigned app workaround, D-10)

**macOS.**
1. Open the `.dmg` and drag **Loudnorm** to Applications.
2. In Terminal, remove the download quarantine. The app is ad-hoc signed, not notarized:
   ```sh
   xattr -dr com.apple.quarantine /Applications/Loudnorm.app
   ```
   If you skip this: on macOS 14, right-click the app → **Open**; on macOS 15 and later, open it once, then **System Settings → Privacy & Security → Open Anyway**.

**Windows.**
1. Run `loudnorm_0.1.0_x64-setup.exe`. SmartScreen shows "Windows protected your PC": click **More info**, then **Run anyway**.
2. It installs per user (no admin prompt) to `%LOCALAPPDATA%\Loudnorm` and adds a Start-menu shortcut.

| | Mac | Windows |
|---|---|---|
| Installs | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 2. Make the test files

The app ships its own engine, so it can make the test files too. This makes a folder `loudnorm test` on the Desktop with four real audio files with non-Latin names, a corrupt file, a non-audio file and a sub-folder, plus a 3-hour `long take.flac` for the close test.

macOS (Terminal):

```sh
F=/Applications/Loudnorm.app/Contents/MacOS/ffmpeg
d="$HOME/Desktop/loudnorm test"; mkdir -p "$d/a folder"
"$F" -v error -f lavfi -i "sine=frequency=1000:duration=20" -af volume=-20dB "$d/tést 音楽 file (1).wav"
"$F" -v error -f lavfi -i "anoisesrc=color=pink:duration=20:amplitude=0.1" -c:a flac "$d/Ünïcödé — 日本語 mix.flac"
"$F" -v error -f lavfi -i "anoisesrc=color=pink:duration=20:amplitude=0.1" -c:a libvorbis "$d/привет мир.ogg"
"$F" -v error -f lavfi -i "anoisesrc=color=pink:duration=20:amplitude=0.1" -c:a libmp3lame -b:a 192k "$d/space & quote's [x].mp3"
head -c 300000 /dev/urandom > "$d/broken.wav"
echo "not audio" > "$d/notes.txt"
"$F" -v error -f lavfi -i "sine=frequency=440:duration=10800" -ac 1 -ar 22050 -c:a flac "$HOME/Desktop/long take.flac"
```

Windows (PowerShell):

```powershell
$F = "$env:LOCALAPPDATA\Loudnorm\ffmpeg.exe"
$d = "$env:USERPROFILE\Desktop\loudnorm test"; New-Item -ItemType Directory -Force "$d\a folder" | Out-Null
& $F -v error -f lavfi -i "sine=frequency=1000:duration=20" -af volume=-20dB "$d\tést 音楽 file (1).wav"
& $F -v error -f lavfi -i "anoisesrc=color=pink:duration=20:amplitude=0.1" -c:a flac "$d\Ünïcödé — 日本語 mix.flac"
& $F -v error -f lavfi -i "anoisesrc=color=pink:duration=20:amplitude=0.1" -c:a libvorbis "$d\привет мир.ogg"
& $F -v error -f lavfi -i "anoisesrc=color=pink:duration=20:amplitude=0.1" -c:a libmp3lame -b:a 192k "$d\space & quote's [x].mp3"
$b = New-Object byte[] 300000; (New-Object Random).NextBytes($b); [IO.File]::WriteAllBytes("$d\broken.wav", $b)
Set-Content -LiteralPath "$d\notes.txt" -Value "not audio"
& $F -v error -f lavfi -i "sine=frequency=440:duration=10800" -ac 1 -ar 22050 -c:a flac "$env:USERPROFILE\Desktop\long take.flac"
```

## 3. First look, with the log running

Start the app from a terminal so its log is captured:
- **macOS:** `/Applications/Loudnorm.app/Contents/MacOS/loudnorm 2>&1 | tee ~/Desktop/loudnorm-mac.log`
- **Windows (PowerShell):** `Start-Process "$env:LOCALAPPDATA\Loudnorm\loudnorm.exe" -RedirectStandardError "$env:USERPROFILE\Desktop\loudnorm-win.log"` (the log is complete once the app has closed; open it in Notepad then).

The window should show:
- A title bar you can drag, with **Settings** on the right.
- A note **"Works on the first drop"** explaining the defaults, with a × button.
- A large **Drop audio files here** area, "or click to choose files".
- The status line **Target: −14 LUFS (Streaming) · Saving next to the originals**.
- Log: `engine ok: ffmpeg 9.1 at …/Loudnorm.app/Contents/MacOS/ffmpeg` (macOS) or `…\Loudnorm\ffmpeg.exe` without a `\\?\` prefix (Windows), and `first frame after … ms; gpu …`. Write down the `gpu` part: on a VM without GPU passthrough, Windows shows `Microsoft Basic Render Driver`, and the log then also says `reduced_motion=true`.

If the window shows **"Loudnorm's audio engine is missing or damaged. Reinstall Loudnorm."** instead of the drop area, that is a **Fail**: click **Show details** and paste the text.

| | Mac | Windows |
|---|---|---|
| All of the above shown | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| `gpu …` / `reduced_motion` from the log | | |
| Screenshot | `step03-mac.png` | `step03-win.png` |

## 4. The note, and settings that survive a restart

1. Click × on the note. It disappears.
2. Quit (Cmd+Q / Ctrl+Q; nothing is running, so it quits at once) and start the app again (step 3). The note stays gone.

| | Mac | Windows |
|---|---|---|
| Note gone after a restart | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 5. Drop the files (handoff §3)

In Finder / Explorer, open `loudnorm test`, select **all 7 items** (Cmd+A / Ctrl+A) and drag them onto the Loudnorm window.

1. While you drag over the window, the drop area turns blue and the window gets a ring.
2. After the drop:
   - A notice **"2 skipped"**, listing "Folders can't be added; drop the files inside: a folder" and "Not an audio file: notes.txt". It goes away by itself after about 10 s.
   - One row per audio file (5), and the drop area shrinks to a strip at the top.
   - `broken.wav` ends **"Can't read this file"** in red, with **Details** and **Retry**. The other files keep going: a failed file never stops the batch.
   - The others end with **before → after** values, for example `−26.0 → −14.0 LUFS`, a green check and **Show in Finder** / **Reveal**. The MP3 shows **≈** before the after value; hover it for the explanation (lossy files are estimates, D-34).
   - The summary reads **4 of 5 done, 1 failed**.
3. Click **Details** on `broken.wav`: the technical error appears in a monospace font, with a **Copy** button.
4. Log lines: the 7 `drop path="…" exists=true` lines (they must match the real names exactly, including `tést 音楽`, `Ünïcödé — 日本語`, `привет мир` and `space & quote's [x]`), `added accepted=5 rejected=2 duplicates=0`, and `batch finished: 4 of 5 done, 1 failed`.

| | Mac | Windows |
|---|---|---|
| Hover shows | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Exact paths in the log | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Notice, rows, summary as above | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Details in monospace | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot | `step05-mac.png` | `step05-win.png` |

## 5b. Keyboard first, then a drag

GPUI 0.3.14 ignored drags right after a key press until the mouse moved over the window; the app works around it. Check it with the pointer kept away from Loudnorm:

1. Click once in Finder / Explorer, then switch to Loudnorm with **Cmd+Tab** / **Alt+Tab** without moving the mouse onto its window.
2. Press **Tab**, then **Cmd+,** / **Ctrl+,** (Settings opens) and **Esc** (it closes).
3. Drag one of the audio files from Finder / Explorer straight onto Loudnorm: the drop area lights up while you drag, and the file is added (here, as the same file again: its row lights up and the notice says "1 already in the queue"). Log: `settings closed`, then `drop: 1 paths`.

| | Mac | Windows |
|---|---|---|
| Drag works right after the keys | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 6. The outputs

1. In `loudnorm test`, each original has a copy next to it with `_normalized` added, for example `tést 音楽 file (1)_normalized.wav`. The originals are unchanged (same size and date).
2. Optional loudness check: measure a copy with the bundled engine. The `input_i` it prints should be within −14 ±0.5.
   - macOS: `"$F" -hide_banner -i "$d/tést 音楽 file (1)_normalized.wav" -af loudnorm=print_format=json -f null - 2>&1 | grep input_i`
   - Windows: `& $F -hide_banner -i "$d\tést 音楽 file (1)_normalized.wav" -af loudnorm=print_format=json -f null - 2>&1 | Select-String input_i`

| | Mac | Windows |
|---|---|---|
| Copies next to the originals, originals unchanged | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| `input_i` (optional) | | |

## 7. Reveal and Open output folder

1. Click **Show in Finder** (macOS) / **Reveal** (Windows) on the `tést 音楽 file (1).wav` row. Finder / Explorer opens `loudnorm test` with **`tést 音楽 file (1)_normalized.wav` selected**, the exact output, not the original.
2. Click **Open output folder**. The folder opens.

| | Mac | Windows |
|---|---|---|
| The exact output file is selected | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Open output folder | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot | `step07-mac.png` | `step07-win.png` |

## 8. The same files again

Drag the same 7 items in again. Nothing new is queued, the 5 existing rows light up briefly, and the notice says **"2 skipped · 5 already in the queue"**. Log: `added accepted=0 rejected=2 duplicates=5`.

| | Mac | Windows |
|---|---|---|
| Queued once, rows highlighted | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 9. Click to browse, and the keyboard

1. Click **Clear completed**: the rows go away (the failed one too), and the big drop area comes back.
2. Click the drop area: the system file picker opens. Pick two files from `loudnorm test` (for example the WAV and the FLAC). They are added and processed. Because their earlier copies exist, the new copies are named `… _normalized (2).…`.
3. Keyboard only: press **Tab** until the drop area has a focus ring, then press **Enter** (or **Space**): the picker opens. Cancel it. Tab on to **Clear completed** and press **Space**: the rows go away.

| | Mac | Windows |
|---|---|---|
| Picker adds files, `(2)` names | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Tab, Enter and Space work | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 10. Settings

Open **Settings** (the button, or Cmd+, / Ctrl+,). It is one screen with no tabs and no Save button.

1. Pick **Podcast (−16 LUFS)**. Press **Esc**: back on the main screen, the status line reads **Target: −16 LUFS (Podcast) · …**.
2. Open Settings again. Pick **Custom** and type `-18,5` (with a comma) in the field: the field shows `-18.5` and the status line (visible at the bottom) reads **−18.5 LUFS (Custom)**. Type `-99` and click elsewhere: the field shows `-70`, the lowest allowed value.
3. Click **Advanced**: true peak ceiling and loudness range appear.
4. **File name → Add a suffix:** type `_loud`. The preview under it reads **Saved as: song_loud.wav**. Clear the field: it says "Enter a suffix". Click elsewhere: the field shows `_loud` again, the suffix still in use.
5. **File name → Replace the original:** a warning opens: **"Replace your original files?"**, saying each original is replaced by a re-encoded copy and that cover art, WAV chunks, MP3 ratings and similar data may be lost (D-35). Press **Enter**: the warning closes and "Add a suffix" stays selected (the safe choice is the default). Open it again and press **Esc**: the same.
6. **Save location → In a folder:** a folder picker opens; pick any folder. Its path shows, and the status line says **Saving to …**. Switch back to **Next to the original**.
7. Set everything back: **Streaming**, suffix `_normalized`.
8. Quit and start again: the settings you left are still there.

| | Mac | Windows |
|---|---|---|
| Steps 1–8 | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot of the warning in 5 | `step10-mac.png` | `step10-win.png` |

## 11. Start on drop off

1. In Settings, turn **Start on drop** off.
2. Drop `привет мир.ogg`: its row says **Waiting for Start** and a **Start** button appears next to the summary.
3. Click **Start**: it processes. Turn **Start on drop** back on.

| | Mac | Windows |
|---|---|---|
| Waits, then Start runs it | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 12. Closing while files are processing (§4.4)

1. Drop `long take.flac` from the Desktop. Its row says **Measuring…** with a spinner (or with seconds counting up on a machine without a GPU).
2. Quit with **Cmd+Q** (macOS) or **Ctrl+Q** (Windows). A prompt asks **"Files are still processing"** with **Cancel files and close** and **Keep working**. Choose **Keep working**: the window stays and the row keeps going.
3. Right after that, drag `привет мир.ogg` from `loudnorm test` onto Loudnorm: it is accepted (its row lights up if it is still listed; otherwise it is added).
4. Now close the window with its **close button** (macOS red button / Windows ×; on Windows also try **Alt+F4**). The same prompt appears. Choose **Cancel files and close**: the app closes within about 3 seconds.
5. On the Desktop, show hidden files (macOS Finder: Cmd+Shift+. ; Windows Explorer: View → Show → Hidden items). There is **no** `.long take.loudnorm-….partial.flac` file and no `long take_normalized.flac`.
6. Start the app again, then quit with Cmd+Q / Ctrl+Q while nothing runs: it quits at once, with no prompt.

Log lines: `close requested, busy=1`, `close prompt answer=keep working`, `close prompt answer=cancel files and close`, `queue closed, clean=true`.

| | Mac | Windows |
|---|---|---|
| Cmd+Q / Ctrl+Q asks; Keep working keeps working | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| A drag right after the prompt is accepted | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Close button (and Alt+F4) ask; Cancel files and close closes | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| No partial file left | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Quits at once when idle | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Screenshot of the prompt | `step12-mac.png` | `step12-win.png` |

## 13. Look and feel

1. **Theme:** with the app open, switch the system between light and dark (macOS: System Settings → Appearance; Windows: Settings → Personalization → Colors → Choose your mode). The app follows at once, without a restart.
2. **Scaling:** at 200 % (Windows: Settings → System → Display → Scale 200 %; macOS: System Settings → Displays → a "Larger text" resolution), text stays sharp and legible and nothing overlaps at the default window size.
3. **Second copy:** with the app open, start it a second time (Windows: from the Start menu; macOS: run the command from step 3 in a second Terminal window). A small window says **"Loudnorm is already running"**; its OK closes it, and the first window is unaffected.
4. Your impression in one line: calm, native-feeling, anything that looked wrong.

| | Mac | Windows |
|---|---|---|
| Live theme switch | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Legible at 200 % | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Second copy message | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Impression | | |

## 14. Optional, Windows only: the engine error

1. Quit the app. In `%LOCALAPPDATA%\Loudnorm`, rename `ffprobe.exe` to `ffprobe.off`.
2. Start the app: instead of the drop area it shows **"Loudnorm's audio engine is missing or damaged. Reinstall Loudnorm."** with **Show details** (the path that was tried).
3. Quit, and rename the file back.

(Skip this on the Mac: changing files inside the signed bundle can stop macOS from opening it.)

| | Windows |
|---|---|
| Engine error shown, details on request | ☐ Pass ☐ Fail |

---

# Phase 6 additions (handoff §7 on macOS and Windows)

These are the §7 checks that need a person on macOS and Windows. Everything else in §7 runs automatically on both in CI (`docs/ACCEPTANCE.md`). Use the builds of the `app-build.yml` run linked in the phase 6 pull request, and keep the log running as in step 3.

## 15. The batch notification

1. Turn **Notify when a batch completes** on (it is on by default).
2. Drop `loudnorm test`'s 7 items, then **click Finder / Explorer right away** so Loudnorm is in the background.
3. **macOS:** the first time, macOS asks whether Loudnorm may send notifications, as the batch starts. Click **Allow**. Log: `notification permission: granted`.
4. When the batch ends, a notification **Loudnorm — 4 of 5 done, 1 failed** appears. Log: `notification: Loudnorm: 4 of 5 done, 1 failed`. Clicking it brings the Loudnorm window back.
5. Drop one file again and keep Loudnorm **in front**: no notification this time (log: `no notification (… window active=true …)`).
6. **macOS only, refusal:** in System Settings → Notifications → Loudnorm, turn notifications off. Run another batch in the background: nothing appears, and the app shows no error.

| | Mac | Windows |
|---|---|---|
| Permission asked when the batch starts (Mac) | ☐ Pass ☐ Fail | — |
| Notification in the background, with the summary | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| None while in front | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Refused quietly (Mac) | ☐ Pass ☐ Fail | — |
| Screenshot | `step15-mac.png` | `step15-win.png` |

## 16. Show log

Open Settings, scroll to the bottom and click **Show log**. Finder / Explorer opens the log folder with **`loudnorm.log` selected**. Open it: the first lines of this run say `Loudnorm 0.1.0 on macOS …` / `… Windows …`, the engine line says `engine launch check: format ffmpeg=Mach-O …; SHA-256 not checked; test encode ok` (Mac) or `format ffmpeg=PE …; SHA-256 matches the pinned x86_64-pc-windows-msvc build; test encode ok` (Windows), and `broken.wav`'s failure is listed with its detail.

| | Mac | Windows |
|---|---|---|
| Log folder opens, `loudnorm.log` selected | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Version, OS, engine check and the failure are in it | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 17. Forty files

Make 40 copies of `tést 音楽 file (1).wav` with long names (macOS: `for i in $(seq -w 1 40); do cp "$d/tést 音楽 file (1).wav" "$HOME/Desktop/many/とても長い日本語のファイル名を持つテスト用の音声ファイル番号$i.wav"; done` after `mkdir ~/Desktop/many`; Windows: the same idea in PowerShell). Drop all 40 at once. While they run, move and resize the window and open Settings: it reacts at once. The summary ends **40 of 40 done**. Log: `ui latency during the batch: … longest stall N ms`; write N down (under 100 is a pass).

| | Mac | Windows |
|---|---|---|
| 40 rows, all done, window responsive | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Longest stall (ms) | | |

## 18. A 3-hour file

Drop `long take.flac` (step 2) and wait: the row shows **Measuring…** with a spinner or a seconds counter for a few minutes, then **Normalizing N %** with the percentage going up steadily. Around 20–50 %, click its **×**: the row turns **Cancelled** within a second, and there is no `.long take….partial.flac` and no `long take_normalized.flac` on the Desktop (show hidden files as in step 12).

| | Mac | Windows |
|---|---|---|
| Measuring shown, then a rising percentage | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| × cancels within a second, nothing left | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 19. Force-quit, and quits without the prompt

1. Drop `long take.flac` and wait for **Normalizing**. Force-quit Loudnorm: macOS **Activity Monitor → Loudnorm → Force Quit**; Windows **Task Manager → Loudnorm → End task**.
2. Windows: Task Manager shows no `ffmpeg.exe` any more. macOS: Activity Monitor may still show `ffmpeg` (macOS has no way to stop it with the app, D-30); that is expected until step 3.
3. Start Loudnorm again. The hidden `.long take.loudnorm-….partial.flac` on the Desktop is gone, and so is any `ffmpeg` process. Log: `journal …: swept killed=[…] orphans=[…] deleted=[…partial.flac]`.
4. **macOS only:** drop `long take.flac` again and, while it measures, quit from the **Dock** (right-click the icon → Quit). There is no prompt (macOS does not let the app ask there); the app waits up to 3 s for its engine to stop. Log: `quit: queue closed clean=true`. No partial file is left; start the app once more to see a clean sweep.

| | Mac | Windows |
|---|---|---|
| Next launch: no partial file, no ffmpeg | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Dock quit leaves nothing (Mac) | ☐ Pass ☐ Fail | — |

## 20. Deleting the settings file

Quit, delete the settings file, start again: every setting is back to its default and the "Works on the first drop" note shows again.
- macOS: `rm ~/Library/Application\ Support/io.github.danshtu.loudnorm/settings.json`
- Windows: `Remove-Item "$env:APPDATA\danshtu\loudnorm\config\settings.json"`

| | Mac | Windows |
|---|---|---|
| Defaults and the note are back | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## 21. A read-only output folder

The copy of a file is saved next to it, so a file in a folder you cannot write to must fail **before** any processing, with a plain message.

- **macOS:** `mkdir ~/Desktop/ro && cp "$d/tést 音楽 file (1).wav" ~/Desktop/ro/ && chmod 555 ~/Desktop/ro`
- **Windows (PowerShell):** `New-Item -ItemType Directory "$env:USERPROFILE\Desktop\ro"; Copy-Item "$d\tést 音楽 file (1).wav" "$env:USERPROFILE\Desktop\ro\"; icacls "$env:USERPROFILE\Desktop\ro" /deny "${env:USERNAME}:(WD,AD)"` (the Read-only checkbox of a folder does not stop new files on Windows; the ACL does)

Drag the WAV from `ro` onto Loudnorm. Its row fails at once with **"Can't write to output folder"** and an **Open settings** action, without ever showing a percentage, and nothing new appears in `ro`. Undo afterwards: `chmod 755 ~/Desktop/ro` / `icacls "$env:USERPROFILE\Desktop\ro" /remove:d $env:USERNAME`.

| | Mac | Windows |
|---|---|---|
| Fails at once with "Can't write to output folder" | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
