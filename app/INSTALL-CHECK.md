# Loudnorm: clean-machine install check (owner)

The phase 7 gate is: **"A machine with no developer tools installs and runs each build"** (handoff §6). You run it on the **draft release** that `release.yml` made, before you publish it (`docs/RELEASING.md`, step 4). In the same session you also do the hand checks still pending from `app/CHECKLIST.md` (steps 15–21, part B below), so everything needs only one sitting on each machine.

**Machines.** Each should be fresh (a new VM or a new user account is fine) with **no developer tools**: no Xcode or Command Line Tools, no Homebrew, no Visual Studio or Build Tools, no Rust, no FFmpeg (Loudnorm must not need one).

| Machine | Packages to install |
|---|---|
| Mac, Apple silicon, macOS 13 or later | `…-macos-arm64.dmg`. Also `…-macos-x86_64.dmg` if you have no Intel Mac: it runs under Rosetta (macOS offers to install Rosetta at the first launch). |
| Intel Mac, macOS 13 or later (if you have one) | `…-macos-x86_64.dmg` |
| Windows 11 VM, x64 | `…-windows-x64-setup.exe` |
| Ubuntu 24.04 LTS (desktop) | `…-linux-amd64.deb`, then `…-linux-x86_64.AppImage` |
| Fedora (current release, desktop) | `…-linux-x86_64.AppImage` |

Install one package at a time and uninstall it before the next one on the same machine.

**How to record results.** Tick Pass or Fail, note anything that surprised you, and attach screenshots and the log lines asked for to the release PR or send them to the lead.

---

# A. Every package: install, launch, one file, uninstall

## A1. Download and check

1. Open the draft release on GitHub (Releases → the draft `Loudnorm vX.Y.Z`; only people with write access see drafts). Download the package for this machine and `SHA256SUMS` into the same folder.
2. Check the download:
   - macOS: `cd ~/Downloads && shasum -a 256 --ignore-missing -c SHA256SUMS`
   - Linux: `cd ~/Downloads && sha256sum --ignore-missing -c SHA256SUMS`
   - Windows (PowerShell): `Get-FileHash .\Loudnorm-*-setup.exe` and compare with its line in `SHA256SUMS`.

   Each line must say `OK` (or the hashes must match).

## A2. Install

Follow the release notes' **Installing** section exactly as a user would; the workarounds there are part of what you are checking (D-10).

- **macOS:** open the `.dmg`, drag **Loudnorm** to **Applications**. Try to open it from Applications: macOS blocks it. Then either run `xattr -dr com.apple.quarantine /Applications/Loudnorm.app`, or use **System Settings → Privacy & Security → Open Anyway**. Note which one you used.
- **Windows:** run the setup file. SmartScreen: **More info → Run anyway**. No administrator prompt appears. Loudnorm is in the Start menu.
- **Ubuntu, `.deb`:** `sudo apt install ./Loudnorm-*-linux-amd64.deb`. apt installs any missing dependencies itself. Loudnorm is in the app menu.
- **AppImage (Ubuntu, Fedora):** `chmod +x Loudnorm-*-linux-x86_64.AppImage`, then run it. If it does not start because FUSE is missing, note it, and run it with `--appimage-extract-and-run`.

| | Mac arm64 | Mac x86_64 | Windows 11 | Ubuntu `.deb` | Ubuntu AppImage | Fedora AppImage |
|---|---|---|---|---|---|---|
| Installs as the notes say | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

## A3. Launch

Start Loudnorm **from a terminal**, so its log is captured:

- macOS: `/Applications/Loudnorm.app/Contents/MacOS/loudnorm 2>&1 | tee ~/Desktop/loudnorm.log`
- Windows (PowerShell): `Start-Process "$env:LOCALAPPDATA\Loudnorm\loudnorm.exe" -RedirectStandardError "$env:USERPROFILE\Desktop\loudnorm.log"` (the file is complete once the app has closed)
- `.deb`: `loudnorm 2>&1 | tee ~/loudnorm.log`
- AppImage: `./Loudnorm-*-linux-x86_64.AppImage 2>&1 | tee ~/loudnorm.log`

Pass when the window opens with the large **Drop audio files here** area and the status line **Target: −14 LUFS (Streaming) · Saving next to the originals**, and the log has:

- `engine ok: ffmpeg 9.1 at …`, pointing inside the installed app (macOS `…/Loudnorm.app/Contents/MacOS/ffmpeg`, Windows `…\AppData\Local\Loudnorm\ffmpeg.exe`, `.deb` `/usr/lib/loudnorm/ffmpeg`, AppImage `…/usr/libexec/loudnorm/ffmpeg`);
- `engine launch check: …; test encode ok`. On Windows and Linux the same line says `SHA-256 matches the pinned … build`; on macOS it says `SHA-256 not checked` (signing changes the file; the hash was checked before packaging);
- `first frame after … ms`.

If the window shows **"Loudnorm's audio engine is missing or damaged"** instead, that is a **Fail**: click **Show details** and copy the text.

| | Mac arm64 | Mac x86_64 | Windows 11 | Ubuntu `.deb` | Ubuntu AppImage | Fedora AppImage |
|---|---|---|---|---|---|---|
| Window and log lines as above | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Linux: Wayland or X11 session? (`echo $XDG_SESSION_TYPE`) | — | — | — | | | |

## A4. One file, default settings (handoff §7, first check)

You need one audio file. The app's own engine can make one, so no other tool is needed (the same commands as `app/CHECKLIST.md` step 2, shortened):

- macOS: `/Applications/Loudnorm.app/Contents/MacOS/ffmpeg -v error -f lavfi -i "sine=frequency=1000:duration=20" -af volume=-20dB ~/Desktop/"tést 音楽 one.wav"`
- Windows (PowerShell): `& "$env:LOCALAPPDATA\Loudnorm\ffmpeg.exe" -v error -f lavfi -i "sine=frequency=1000:duration=20" -af volume=-20dB "$env:USERPROFILE\Desktop\tést 音楽 one.wav"`
- `.deb`: `/usr/lib/loudnorm/ffmpeg -v error -f lavfi -i "sine=frequency=1000:duration=20" -af volume=-20dB ~/"tést 音楽 one.wav"`
- AppImage: `./Loudnorm-*-linux-x86_64.AppImage --appimage-extract usr/libexec/loudnorm/ffmpeg > /dev/null && squashfs-root/usr/libexec/loudnorm/ffmpeg -v error -f lavfi -i "sine=frequency=1000:duration=20" -af volume=-20dB ~/"tést 音楽 one.wav"` (or use any music file you have)

Then:

1. Note the file's checksum: `shasum -a 256 <file>` (macOS), `sha256sum <file>` (Linux), `Get-FileHash <file>` (Windows).
2. Drag the file from Finder / Explorer / the file manager onto the Loudnorm window. Change no settings.
3. The row goes through **Measuring** and **Normalizing N %** to **Done**, showing the loudness before (about **−41 LUFS** for the generated tone; the pinned engine measures −41.05) and after (**−14.0 LUFS**).
4. Next to the original there is now `tést 音楽 one_normalized.wav`.
5. The original is untouched: its checksum is the same as in step 1.
6. Optional, the loudness of the copy, measured by the bundled engine (use the same `ffmpeg` path as above): `<ffmpeg> -hide_banner -i "<copy>" -af loudnorm=print_format=json -f null - 2>&1 | grep input_i` (Windows: `| Select-String input_i`). It must be within −14 ±0.5.
7. Click **Show in Finder** / **Reveal** on the row: the file manager opens with the `_normalized` copy selected.

| | Mac arm64 | Mac x86_64 | Windows 11 | Ubuntu `.deb` | Ubuntu AppImage | Fedora AppImage |
|---|---|---|---|---|---|---|
| Done, copy next to the original | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| Original's checksum unchanged | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| `input_i` of the copy (optional) | | | | | | |
| Reveal selects the copy | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

**On the Mac arm64 and the Windows VM, do part B now**, before uninstalling.

## A5. Uninstall

Quit Loudnorm first.

- **macOS:** drag `/Applications/Loudnorm.app` to the Trash. Settings and the log stay in `~/Library/Application Support/io.github.danshtu.loudnorm/`; delete that folder too for a clean next install.
- **Windows:** **Settings → Apps → Installed apps → Loudnorm → Uninstall**. Afterwards `%LOCALAPPDATA%\Loudnorm` is gone or empty, and the Start-menu entry is gone. Settings and the log stay in `%APPDATA%\danshtu\loudnorm\` (`config\settings.json`, `data\logs\`); delete that folder too for a clean next install.
- **`.deb`:** `sudo apt remove loudnorm`. Afterwards `/usr/lib/loudnorm` and `/usr/bin/loudnorm` are gone. Settings (`~/.config/loudnorm/`) and the log (`~/.local/share/loudnorm/`) stay; delete them too for a clean next install (the AppImage uses the same folders).
- **AppImage:** delete the file (and `squashfs-root` if you extracted it).

| | Mac arm64 | Mac x86_64 | Windows 11 | Ubuntu `.deb` | Ubuntu AppImage | Fedora AppImage |
|---|---|---|---|---|---|---|
| Removed cleanly | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

---

# B. Pending hand checks, Mac and Windows (`app/CHECKLIST.md` steps 15–21)

These are the §7 checks that only a person can do on macOS and Windows (`docs/ACCEPTANCE.md`). Do them with the **release build you just installed** (not the CI artifact that `CHECKLIST.md` step 0 names), with the log running as in A3. First make the test files of `CHECKLIST.md` step 2 (it uses the bundled engine; the paths there match the installed app).

Follow each step as written in `app/CHECKLIST.md` and fill in its table there or here:

| Step | What it checks | Mac | Windows |
|---|---|---|---|
| 15 | The batch notification: shown only in the background, with the summary; macOS asks permission when the first batch starts, and a refusal is silent | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| 16 | **Show log** opens the log folder with `loudnorm.log` selected; the log has the version, OS, engine check and the failure | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| 17 | Forty files with long names: all done, window responsive; write down the longest stall (ms) | ☐ Pass ☐ Fail ___ ms | ☐ Pass ☐ Fail ___ ms |
| 18 | A 3-hour file: Measuring, then a rising percentage; × cancels within a second and leaves nothing | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| 19 | Force-quit mid-file: the next launch leaves no partial file and no `ffmpeg`; macOS Dock quit leaves nothing | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| 20 | Deleting the settings file restores the defaults and the note | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |
| 21 | A file in a read-only folder fails at once with "Can't write to output folder" | ☐ Pass ☐ Fail | ☐ Pass ☐ Fail |

If you have not yet done the phase 5 steps of `CHECKLIST.md` (steps 3–14: first look, settings, drops, outputs, reveal, duplicates, browse and keyboard, closing while busy, look and feel), they fit in the same session, before step 15.

---

# C. Result

The phase 7 gate passes when every package passes A2–A5. Part B closes the remaining owner rows of `docs/ACCEPTANCE.md`. Anything that fails goes back to the lead before the draft is published; a fix means a new version and a new draft (`docs/RELEASING.md`), never replaced files in this one.
