# Acceptance (handoff §7), phase 6

One row per §7 check and OS, with its evidence. Evidence is one of:

- **Automated test**: a test in `crates/loudnorm-core/tests/acceptance.rs` (`a01_…` to `a10_…`) that runs the real, pinned engine through the queue. CI runs it on all three OSes ([CI runs](#ci-runs)); each test prints an `ACCEPTANCE` line with its numbers, kept as the `acceptance-<os>` artifact. The same tests also run against each OS's **packaged** engine in `app-build.yml`.
- **Real app, Linux**: `app/scripts/linux-p6-e2e.sh`, the packaged AppImage with real Thunar drags, on **Wayland** (nested weston) and **X11** (Xvfb). Results are in [Linux runs](#linux-runs-of-the-real-app).
- **Owner hand check pending**: a step of `app/CHECKLIST.md` (Phase 6 additions, steps 15–20, and the P5 steps it names) on the owner's Mac and Windows VM.

The core decides most of §7 (naming, checks, cleanup, the journal), and the same core runs on every OS, so a core test on an OS is real evidence for that OS. What only the window shows (the reveal selection, the drag itself, the window staying responsive, the notification) needs the real app: automated on Linux, by hand on macOS and Windows.

## The checks

| # | §7 check | OS | Evidence | Status |
|---|---|---|---|---|
| 1 | One file, default settings: a correct copy next to the original, original untouched | Linux | `a01_one_file_with_default_settings` (WAV, MP3, FLAC: output name, −14 ±0.5 LU, TP ≤ −0.9, original SHA-256 and mtime unchanged); real app Wayland + X11 (4 outputs re-measured, originals `sha256sum -c` OK) | Pass |
| 1 | | macOS | `a01_…` in CI and against the packaged, signed engine (`app-build.yml`) | CI |
| 1 | | Windows | `a01_…` in CI and against the installed engine (`app-build.yml`) | CI |
| 2 | 40 files: window responsive, correct summary | Linux | `a02_forty_files_…` (summary exact, UI-thread calls < 100 ms); real app Wayland + X11: 40 long Japanese names dropped from Thunar, all queued and done, `ui latency during the batch` longest stall (numbers below) | Pass |
| 2 | | macOS | `a02_…` in CI (core part); window responsiveness: owner checklist step 17 | CI + owner hand check pending |
| 2 | | Windows | `a02_…` in CI (core part); window responsiveness: owner checklist step 17 | CI + owner hand check pending |
| 3 | A several-hours file: believable progress, quick cancel | Linux | `a03_three_hour_file_progress_and_quick_cancel` (CI job `acceptance-long`, and locally: numbers below); `a03_long_file_…` (10 min) in CI; real app Wayland + X11 with a 3-hour file: measuring shown, rising percentage, Cancel all | Pass |
| 3 | | macOS | `a03_long_file_progress_and_quick_cancel` (10 min) in CI; the 3-hour file by hand: owner checklist step 18 | CI + owner hand check pending |
| 3 | | Windows | `a03_long_file_progress_and_quick_cancel` (10 min) in CI; owner checklist step 18 | CI + owner hand check pending |
| 4 | Names with spaces, non-Latin characters, punctuation | Linux | `a04_names_…` (10 names: spaces, CJK, Cyrillic, Arabic/Hebrew, emoji, `'&;[]()#%+=@~`, a leading dash, curly quotes; every format); real app: 7 byte-exact drop paths and 40 long Japanese names on Wayland and X11 | Pass |
| 4 | | macOS | `a04_…` in CI and against the packaged engine; real drags: P5 checklist step 5 | CI + owner hand check pending |
| 4 | | Windows | `a04_…` in CI and against the installed engine; real drags: P5 checklist step 5 | CI + owner hand check pending |
| 5 | Empty or corrupt file: plain message, batch goes on | Linux | `a05_empty_and_corrupt_files_…` (empty, random bytes, truncated M4A → "Can't read this file", later files done); real app: `broken.wav` fails, 4 others done | Pass |
| 5 | | macOS | `a05_…` in CI and against the packaged engine | CI |
| 5 | | Windows | `a05_…` in CI and against the installed engine | CI |
| 6 | Read-only output folder reported before processing | Linux | `a06_read_only_output_folder_…` ("Can't write to output folder"; the engine is never called: 0 probes, measures, encodes) | Pass |
| 6 | | macOS | `a06_…` in CI (`chmod 555`) | CI |
| 6 | | Windows | `a06_…` in CI (an ACL denying "create files" to Everyone, since the read-only attribute does not stop new files on Windows) | CI |
| 7 | The same file dropped twice is queued once | Linux | `a07_the_same_file_twice_…` (same drop, later drop, `./`, `sub/../`, a symlink); real app: drop again → `duplicates=1`, the row lights up | Pass |
| 7 | | macOS | `a07_…` in CI (also the other-case spelling, APFS being case-insensitive) | CI |
| 7 | | Windows | `a07_…` in CI (also the other-case spelling, NTFS being case-insensitive) | CI |
| 8 | Reveal selects the exact output file | Linux | real app Wayland + X11: `org.freedesktop.FileManager1.ShowItems` with the output's exact URI (D-Bus log) | Pass |
| 8 | | macOS | P5 checklist step 7 | Owner hand check pending |
| 8 | | Windows | P5 checklist step 7 | Owner hand check pending |
| 9 | Settings survive a restart; deleting the file restores defaults | Linux | `a09_settings_…`; real app: the dismissed note stays dismissed after a restart, and is back after `settings.json` is deleted | Pass |
| 9 | | macOS | `a09_…` in CI; owner checklist steps 4 and 20 | CI + owner hand check pending |
| 9 | | Windows | `a09_…` in CI; owner checklist steps 4 and 20 | CI + owner hand check pending |
| 10 | Force-quit mid-batch: no partial files, next launch clean | Linux | `a10_force_quit_…` (re-exec'd app killed with SIGKILL mid-encode, relaunched: sweep, no partial, no ffmpeg, a normal run); `a10_quit_that_cuts_the_cleanup_short_…`; `a10_close_completes_…`; real app Wayland + X11: `kill -9` mid-encode, ffmpeg gone at once, the next launch deletes the partial file | Pass |
| 10 | | macOS | `a10_…` in CI and against the packaged engine (the orphaned ffmpeg is killed by the next launch's sweep); by hand: owner checklist step 19 | CI + owner hand check pending |
| 10 | | Windows | `a10_…` in CI (TerminateProcess; the Job Object stops ffmpeg) and against the installed engine; owner checklist step 19 | CI + owner hand check pending |

"CI" in the status column becomes "Pass" once the PR's runs below are green.

## CI runs

Filled in from the PR (`ci.yml` and `app-build.yml`):

- `ci.yml`: _pending_
- `ci.yml` `acceptance-long` (3-hour file, Linux): _pending_
- `app-build.yml`: _pending_

## Linux runs of the real app

`app/scripts/linux-p6-e2e.sh` with the AppImage built from this branch (`cargo packager`), Mesa llvmpipe (no GPU), Thunar 4.20, weston 15, on 2026-12-01. _Numbers pending._

## Local runs of the automated tests

`CI=true cargo nextest run -p loudnorm-core --test acceptance --no-capture` on the Linux dev machine (4 cores):

```
a01 quiet tone.wav: output "quiet tone_normalized.wav" at -13.95 LUFS / -13.95 dBTP, original sha256 unchanged
a01 song.mp3: output "song_normalized.mp3" at -14.30 LUFS / -3.94 dBTP, original sha256 unchanged
a01 take.flac: output "take_normalized.flac" at -14.00 LUFS / -3.61 dBTP, original sha256 unchanged
a02: 40 files in 2.5 s with 2 workers; summary 40 of 40 done; add() 447 µs; UI thread: 158 ticks, longest call 173 µs, longest gap 18.0 ms
a03 10 min: cancel while measuring 1.7 ms; measured in 13.4 s; 16 progress updates from 0.00% to 51.26% (largest step 3.44) in 1.5 s of encoding; cancel while encoding 1.4 ms; no partial file, no ffmpeg left
a04: 10 names done and re-measured at -14 +-0.5 LU
a05: empty, random-bytes and truncated files failed with "Can't read this file"; the 2 good files after them finished
a06: "Can't write to output folder" after 149 µs, before probe, measure or encode (engine calls 0/0/0)
a07: dropped 6 times (4 spellings): queued once, highlighted 5 times
a09: every setting changed, saved, reloaded equal; file deleted, defaults loaded without a warning
a10 close: queue closed clean in 0.56 ms; ffmpeg gone, no partial file
a10 force-quit: after the kill: 1 partial file, ffmpeg alive=false; next launch deleted 1; no partial file, the same file then ran normally
a10 quit cut short: next launch clean; the same file then ran normally
```

The 3-hour file (`--run-ignored ignored-only -E 'test(three_hour)'`), 5 min 20 s in all:

```
a03 3 h: 10800 s file generated in 50.9 s; cancel while measuring 1.4 ms; measured in 259.4 s; 81 progress updates from 0.00% to 15.03% (largest step 0.19) in 8.0 s of encoding; cancel while encoding 5.5 ms; no partial file, no ffmpeg left
```

## What is not automated, and why

- **macOS and Windows windows** (reveal, real drags from Finder/Explorer, responsiveness, the notification, the Dock quit): CI runners can launch the app (it does, in `app-build.yml`) but there is no file manager to drag from or check a selection in. These are the owner's checklist steps.
- **The macOS notification permission prompt** needs a person to answer it.
- **Logout** (macOS, Windows) and **SIGTERM** (Linux): the app does not intercept them beyond GPUI's quit handler. What they leave behind is exactly what a force-quit leaves, which `a10_…` covers: the next launch's sweep removes it.
