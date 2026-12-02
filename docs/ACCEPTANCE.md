# Acceptance (handoff §7), phase 6

One row per §7 check and OS, with its evidence. Evidence is one of:

- **Automated test**: a test in `crates/loudnorm-core/tests/acceptance.rs` (`a01_…` to `a10_…`) that runs the real, pinned engine through the queue. CI runs it on all three OSes ([CI runs](#ci-runs)); each test prints an `ACCEPTANCE` line with its numbers, kept as the `acceptance-<os>` artifact. The same tests also run against each OS's **packaged** engine in `app-build.yml`.
- **Real app, Linux**: `app/scripts/linux-p6-e2e.sh`, the packaged AppImage with real Thunar drags, on **Wayland** (nested weston) and **X11** (Xvfb). Results are in [Linux runs](#linux-runs-of-the-real-app).
- **Owner hand check pending**: a step of `app/CHECKLIST.md` (Phase 6 additions, steps 15–20, and the P5 steps it names) on the owner's Mac and Windows VM.

The core decides most of §7 (naming, checks, cleanup, the journal), and the same core runs on every OS, so a core test on an OS is real evidence for that OS. What only the window shows (the reveal selection, the drag itself, the window staying responsive, the notification) needs the real app: automated on Linux, by hand on macOS and Windows.

## The checks

| # | §7 check | OS | Evidence | Status |
|---|---|---|---|---|
| 1 | One file, default settings: a correct copy next to the original, original untouched | Linux | `a01_one_file_with_default_settings` (WAV, MP3, FLAC: output name, −14 ±0.5 LU, TP ≤ −0.9, original SHA-256 and mtime unchanged); real app on Wayland and X11 (4 outputs re-measured, originals `sha256sum -c` OK) | Pass |
| 1 | | macOS | `a01_…` in CI and against the packaged, signed engine (`app-build.yml`); the drop itself: P5 checklist steps 5–6 | Pass (CI, core) + owner hand check pending |
| 1 | | Windows | `a01_…` in CI and against the installed engine; the drop itself: P5 checklist steps 5–6 | Pass (CI, core) + owner hand check pending |
| 2 | 40 files: window responsive, correct summary | Linux | `a02_forty_files_…` (summary exact, every queue call from the stand-in UI thread < 100 ms; its wake-up gaps are reported, not judged, since on CI runners they include OS scheduling); real app on Wayland and X11: 40 long Japanese names dragged from Thunar, all queued and done, UI-thread stalls measured (below) | Pass |
| 2 | | macOS | `a02_…` in CI (core part); the window: owner checklist step 17 | Pass (CI, core) + owner hand check pending |
| 2 | | Windows | `a02_…` in CI (core part); the window: owner checklist step 17 | Pass (CI, core) + owner hand check pending |
| 3 | A several-hours file: believable progress, quick cancel | Linux | `a03_three_hour_file_progress_and_quick_cancel` (CI job `acceptance-long`, and locally, numbers below); `a03_long_file_…` (10 min) in CI; real app on Wayland and X11 with a 3-hour file: measuring shown, rising percentage, Cancel all | Pass |
| 3 | | macOS | `a03_long_file_…` (10 min) in CI; the 3-hour file in the window: owner checklist step 18 | Pass (CI, core) + owner hand check pending |
| 3 | | Windows | `a03_long_file_…` (10 min) in CI; owner checklist step 18 | Pass (CI, core) + owner hand check pending |
| 4 | Names with spaces, non-Latin characters, punctuation | Linux | `a04_names_…` (10 names: spaces, CJK, Cyrillic, Arabic/Hebrew, emoji, `'&;[]()#%+=@~`, a leading dash, curly quotes; every format); real app: 7 byte-exact drop paths and 40 long Japanese names on Wayland and X11 | Pass |
| 4 | | macOS | `a04_…` in CI and against the packaged engine; names through a real drag: P5 checklist step 5 | Pass (CI, core) + owner hand check pending |
| 4 | | Windows | `a04_…` in CI and against the installed engine; P5 checklist step 5 | Pass (CI, core) + owner hand check pending |
| 5 | Empty or corrupt file: plain message, batch goes on | Linux | `a05_empty_and_corrupt_files_…` (empty, random bytes, truncated M4A → "Can't read this file", later files done); real app: `broken.wav` fails, the 4 others are done | Pass |
| 5 | | macOS | `a05_…` in CI and against the packaged engine; in the window: P5 checklist step 5 (`broken.wav`) | Pass (CI, core) + owner hand check pending |
| 5 | | Windows | `a05_…` in CI and against the installed engine; P5 checklist step 5 | Pass (CI, core) + owner hand check pending |
| 6 | Read-only output folder reported before processing | Linux | `a06_read_only_output_folder_…` ("Can't write to output folder"; the engine is never called: 0 probes, measures, encodes); real app on Wayland and X11: a file dragged from a `chmod 555` folder fails with "Can't write to output folder" and no progress (`linux-p6-e2e.sh`, re-run on this commit; the reviewer also saw it with Open settings on X11) | Pass |
| 6 | | macOS | `a06_…` in CI (`chmod 555`); in the window: owner checklist step 21 | Pass (CI, core) + owner hand check pending |
| 6 | | Windows | `a06_…` in CI (an ACL denying "create files" to Everyone: the read-only attribute does not stop new files on Windows); owner checklist step 21 | Pass (CI, core) + owner hand check pending |
| 7 | The same file dropped twice is queued once | Linux | `a07_the_same_file_twice_…` (same drop, later drop, `./`, `sub/../`, a symlink; hard links in two folders stay two files); real app: dropped again → `duplicates=1`, the row lights up | Pass |
| 7 | | macOS | `a07_…` in CI (also the other-case spelling: APFS is case-insensitive); in the window: P5 checklist step 8 | Pass (CI, core) + owner hand check pending |
| 7 | | Windows | `a07_…` in CI (also the other-case spelling: NTFS is case-insensitive); P5 checklist step 8 | Pass (CI, core) + owner hand check pending |
| 8 | Reveal selects the exact output file | Linux | real app on Wayland and X11: `org.freedesktop.FileManager1.ShowItems` with the output's exact URI (D-Bus log) | Pass |
| 8 | | macOS | P5 checklist step 7 | Owner hand check pending |
| 8 | | Windows | P5 checklist step 7 | Owner hand check pending |
| 9 | Settings survive a restart; deleting the file restores defaults | Linux | `a09_settings_…`; real app: the dismissed note stays dismissed after a restart and is back after `settings.json` is deleted | Pass |
| 9 | | macOS | `a09_…` in CI; owner checklist steps 4 and 20 | Pass (CI, core) + owner hand check pending |
| 9 | | Windows | `a09_…` in CI; owner checklist steps 4 and 20 | Pass (CI, core) + owner hand check pending |
| 10 | Force-quit mid-batch: no partial files, next launch clean | Linux | `a10_force_quit_…` (a re-exec'd app killed with SIGKILL mid-encode, relaunched: sweep, no partial, no ffmpeg, a normal run); `a10_quit_that_cuts_the_cleanup_short_…`; `a10_close_completes_…`; real app on Wayland and X11: `kill -9` mid-encode, ffmpeg gone, the next launch deletes the partial file | Pass |
| 10 | | macOS | `a10_…` in CI and against the packaged engine (ffmpeg survives the kill, D-30; the next launch's sweep kills it); by hand: owner checklist step 19 | Pass (CI, core) + owner hand check pending |
| 10 | | Windows | `a10_…` in CI (TerminateProcess; the Job Object stops ffmpeg) and against the installed engine; owner checklist step 19 | Pass (CI, core) + owner hand check pending |

"Pass (CI, core)" means the core's automated test of the row passed on that OS in the PR's runs below, which covers what the core decides (names, checks, messages, cleanup). The window itself (the drop, the rows, the responsiveness, the reveal) on macOS and Windows is the "owner hand check pending" part.

## Review fix round (commit `260f849`)

The independent review re-ran every §7 row (including the Linux real-app run, on Wayland and X11) and found two blocking defects outside §7's wording, both fixed and re-verified here:

- Overwrite-original no longer replaces a file that lost part of its audio: tail junk is tolerated only when the audio decoded to the length the file declares (MP3 Xing frame count, FLAC STREAMINFO, the container otherwise), and the output is cut to that length (`pipeline::overwrite_original_tolerates_junk_after_the_audio_only`: 5 damaged files refused byte-identical, 9 healthy-with-junk files replaced at the declared length).
- No engine call can reach a shell: the child execs with `execve` itself (`process::tests::garbage_is_not_run_by_the_shell_fallback`, with a control showing the old `execvp` path did run an empty-`#!` file in a shell).

Re-run on this commit:

- Gate locally: 304 tests passed, 2 skipped (the ignored 3-hour test and the ignored benchmark); clippy, fmt, deny, release build, packages.
- `linux-p6-e2e.sh` on the AppImage of `260f849`: **Wayland 42/42, X11 42/42** (two new checks: a file in a `chmod 555` folder fails with "Can't write to output folder", with no progress, row 6). 3-hour file measured in 149 s / 143 s, Cancel all 129 ms / 359 ms; longest UI stall per batch: Wayland 9 / 16 / 6 ms, X11 91 (first batch, llvmpipe) / 16 / 0 / 3 ms.
- `app-build.yml` [run 46808685676](https://github.com/danshtu/loudnorm/actions/runs/46808685676) (tag `app-build-p6-3`), the last of the three runs: see the PR for its result.
- `ci.yml`: the checks of PR #10 on its head commit.

## Review fix round 2: overwrite-original and declared lengths

The second review found the declared length still fell back to FFmpeg's duration for other formats, which follows the file size for WAV and ADTS, so a WAV or ADTS cut short could replace its original. Now:

- The declared length comes only from a header the end of the file cannot change: an MP3 Xing/Info frame count, FLAC STREAMINFO, a WAV `data` chunk (RF64 → unknown), an AIFF `COMM` chunk, an MP4/M4A `mvhd`. Every other format declares nothing.
- In overwrite-original mode a file that decodes more than 0.5 s shorter than its declared length is refused, **even with no decoder error** (a WAV cut on a sample boundary). Outside that mode the copy is made, with a row warning.
- Junk after the audio is tolerated only for those five formats. Elsewhere any decoder error refuses the replacement.
- **Accepted risks**, stated in the row warning, the D-35 dialog and the `Measurement` docs: (a) damage confined to the last ~0.5 s of the audio may go unnoticed; (b) if a header understates the length by less than 0.5 s and junk follows, up to that much real audio at the end is cut; (c) only MP3 with a Xing/Info header, FLAC, WAV, AIFF and M4A get junk tolerance.

Tests (real engine): `pipeline::overwrite_original_refuses_short_files_and_untolerated_formats`.
- Refused, original byte-identical: WAV cut at 31/50/73 % and on a sample boundary (0 decoder errors), AIFF and M4A cut at 50 %, ADTS cut at 31/50 %, ADTS with junk appended (47 decoder errors).
- Ogg, Ogg with zeros, Opus and WMA with 200 KB of random bytes appended give the engine **no decoder error**: their demuxers skip the junk. Then the file decodes like a clean one and is processed as before P6, at its full length. There is nothing to refuse on.
- WAV with junk after its `data` chunk is replaced at its full length.
- Outside overwrite mode a short WAV gets "… but its header says …".

The earlier test `overwrite_original_tolerates_junk_after_the_audio_only` (MP3/FLAC) still passes.

## CI runs

First round, all green on commit `1ff7733` (PR #10):

- **`ci.yml`**, [run 46794686104](https://github.com/danshtu/loudnorm/actions/runs/46794686104): the acceptance tests first, then the rest of the workspace, on [Linux](https://github.com/danshtu/loudnorm/actions/runs/46794686104/job/143165737439), [macOS](https://github.com/danshtu/loudnorm/actions/runs/46794686104/job/143171392700) (11 acceptance tests, then 278 tests) and [Windows](https://github.com/danshtu/loudnorm/actions/runs/46794686104/job/143171392716) (11, then 266). The `ACCEPTANCE` lines are in each job's log and its `acceptance-<os>` artifact. Highlights:
  - macOS `a10` force-quit: ffmpeg was still running after the kill, as expected without kill-on-parent-death (D-30); the next launch's sweep killed it (`killed=[7985]`), deleted the partial file, then ran the file normally. (On Linux and Windows the "still running" value printed right after the kill is only a snapshot: the OS stops ffmpeg with the app, sometimes a moment later.)
  - Windows `a06`: "Can't write to output folder … Access is denied", engine calls 0/0/0. `a07` on both: the other-case spelling recognised as the same file (case-insensitive volume).
  - `a02` (40 files), longest gap of the stand-in UI thread: 80 ms on the macOS runner, 48 ms on Windows, 18 ms locally; longest call into the queue under 0.5 ms everywhere.
- **`ci.yml` `acceptance-long`**, [job](https://github.com/danshtu/loudnorm/actions/runs/46794686104/job/143171392747): `a03 3 h: 10800 s file generated in 69.6 s; cancel while measuring 3.8 ms; measured in 302.7 s; 80 progress updates from 0.00% to 10.89% (largest step 0.27) in 8.0 s of encoding; cancel while encoding 273 ms; no partial file, no ffmpeg left` (6 min 22 s).
- **`app-build.yml`**, [run 46794689227](https://github.com/danshtu/loudnorm/actions/runs/46794689227) (tag `app-build-p6-2`), every OS:
  - Linux: launch check `format ffmpeg=ELF ffprobe=ELF; SHA-256 matches the pinned x86_64-unknown-linux-gnu build; test encode ok` in the installed `.deb` (X11 and Wayland) and the AppImage; a garbage engine (`it is not a ELF executable (41 bytes)`) and a modified one (`its SHA-256 … is not the pinned build's`) both show the engine error, and no stray file appears; the acceptance tests `a01 a04 a05 a10` pass against `/usr/lib/loudnorm/ffmpeg` (6 tests).
  - macOS: `cargo xtask verify-engine` (hash of the pinned build) **before** signing; the signed bundle's launch check `format ffmpeg=Mach-O ffprobe=Mach-O; SHA-256 not checked; test encode ok in 20 ms`; the acceptance tests pass against the signed `Loudnorm.app/Contents/MacOS/ffmpeg` (6 tests; in its force-quit the sweep killed the surviving ffmpeg, `killed=[16441]`).
  - Windows: launch check `format ffmpeg=PE ffprobe=PE; SHA-256 matches the pinned x86_64-pc-windows-msvc build; test encode ok in 86 ms` in the installed app; the acceptance tests pass against `%LOCALAPPDATA%\Loudnorm\ffmpeg.exe` (6 tests).
- `app-build.yml` [run 46790657905](https://github.com/danshtu/loudnorm/actions/runs/46790657905) (`app-build-p6-1`) failed and led to the two fixes in `1ff7733`: the unpinned linuxdeploy AppImage plugin now rejects cargo-packager's AppRun mode, and the sweep reported an engine that Windows was already terminating as an error.

## Linux runs of the real app

`app/scripts/linux-p6-e2e.sh` with the AppImage built from commit `e310115` (`cargo packager`), Mesa llvmpipe (no GPU, so reduced motion), Thunar 4.20, weston 15, 3-hour long file, on 2026-12-01. **Wayland 40/40 checks pass, X11 40/40.** The check lists, logs, D-Bus excerpts and screenshots are in `docs/evidence/p6/` of commit `b5d5e90` (`git show b5d5e90 --stat`; removed from the tree in the next commit, as in P5).

| | Wayland (nested weston) | X11 (Xvfb) |
|---|---|---|
| Launch check | `format ffmpeg=ELF ffprobe=ELF; SHA-256 matches the pinned x86_64-unknown-linux-gnu build; test encode ok in 18 ms` | same, 15 ms |
| 7 items dragged from Thunar | 7 byte-exact paths; 5 queued, folder and `.txt` rejected; `broken.wav` "Can't read this file"; **4 of 5 done, 1 failed** | same |
| Outputs re-measured | −14.30 (MP3), −13.95 (WAV), −14.01 (FLAC), −14.21 (Ogg) LUFS; originals `sha256sum -c` OK | same values |
| Notification (window in the background) | `Notify` on D-Bus: "Loudnorm", "4 of 5 done, 1 failed" (shown by dunst) | same |
| Reveal | `FileManager1.ShowItems` with the output's exact URI | same |
| Same file again | `accepted=0 rejected=0 duplicates=1`, row highlighted | same |
| 40 long Japanese names | 40 queued and done, **44 of 45 done, 1 failed** | same; `X11 drop: GPUI read 14 paths, the property holds 40` |
| UI thread, longest stall per batch (50 ms ticks; X11's first batch has a thin margin, 84–100 ms over several runs, on llvmpipe; accepted for the fallback platform with software rendering) | 9 ms (first batch), 17 ms (40 files, 6 s), 6 ms (3-hour file, 146 s) | **87 ms** (first batch: the first rows with CJK text drawn on llvmpipe), 15 ms (40 files), 3 ms (3-hour file) |
| Show log | `ShowItems` with `…/loudnorm/logs/loudnorm.log` | same |
| 3-hour file | "Measuring" with a seconds counter for 142 s, then 32 rising progress values; **Cancel all → Cancelled in 307 ms** (includes the UI's 500 ms event batching in reduced motion); no partial file, no output | 143 s, 31 values, **450 ms** |
| `kill -9` mid-encode | partial file present, ffmpeg gone 2 s later (PDEATHSIG); next launch: `swept … deleted=[".force quit 強制終了_normalized.loudnorm-47.partial.mp3"]`, folder clean, launch check passes | same |
| Settings | the dismissed note stays dismissed after the restart; after deleting `settings.json` the defaults load (`defaults_note_dismissed: false`) | same |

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
a10 force-quit: after the kill: 1 partial file; next launch deleted 1; no partial file, no ffmpeg, the same file then ran normally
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
