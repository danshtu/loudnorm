# Agent Handoff: Loudness Normalizer Desktop App

## 1. Your role

You are the lead agent for this build. You own the plan, delegate implementation to worker agents, review everything they return, and decide when each phase is finished. You do not need to write most of the code yourself; you are accountable for it matching this document.

The owner is a working software developer who wants a small, stable tool, not a feature-rich audio suite. When a choice is not covered here, pick the option that keeps the app smaller and safer for the user's files, and record it in the decision log (section 8).

This document deliberately names no programming language, UI toolkit, or audio library. Choosing them is your first task (section 6, Phase 0).

## 2. The product

A desktop app for Windows, macOS, and Linux that makes audio files a consistent loudness. The user opens the app, drops one or many audio files onto the window, and gets normalized copies saved where their preferences say, with no further input.

Four principles decide every trade-off:

1. **Works on the first drop.** A user who never opens settings still gets a sensible result.
2. **Never destructive by default.** Originals are not overwritten unless the user explicitly turns that on.
3. **The app is a wrapper.** Loudness measurement and processing are delegated to an established, widely used audio engine. No hand-written signal processing.
4. **Small scope.** The app normalizes loudness and nothing else.

## 3. User flow

1. The app opens to a window that is one large drop target. A status line shows the active loudness target and where files will be saved.
2. The user drops files, or clicks to browse.
3. Each file is checked, added to a queue, and processing starts immediately.
4. Each file is measured, then normalized, then saved.
5. Each finished file shows its before and after loudness and a control that reveals the file in the system file manager.
6. When the whole batch finishes and the app is not in focus, the user gets a system notification.

## 4. Requirements

### 4.1 Screens

**Main window, idle.** Full-window drop target, status line, a settings control, and a one-time dismissible note explaining the defaults.

**Main window, working.** The drop target shrinks but stays usable. Below it is the queue, one row per file, with a summary line ("3 of 5 done, 1 failed"). Batch actions: cancel all, clear completed, open the output folder.

**Settings.** One screen, no tabs. Changes save as they are made; there is no Save button.

### 4.2 Settings and defaults

| Setting | Options | Default |
|---|---|---|
| Loudness target | Streaming (-14 LUFS), Podcast (-16), Broadcast (-23), Custom | Streaming, -14 LUFS |
| True peak ceiling (advanced) | Number | -1.0 dBTP |
| Loudness range (advanced) | Number | 11 |
| Save location | Next to the original, or a fixed folder | Next to the original |
| File naming | Add a suffix, or overwrite the original (with a warning) | Suffix `_normalized` |
| Name conflict | Rename with a counter, overwrite, skip | Rename with a counter |
| Output format | Same as input, or force a lossless format | Same as input |
| Start on drop | On / off | On |
| Notify when batch completes | On / off | On |

When the output is a lossy format, the copy should not be lower quality than the original.

### 4.3 Queue row states

| State | What the user sees |
|---|---|
| Waiting | Dimmed row |
| Measuring | Activity indicator and a label, so a long file does not look frozen |
| Normalizing | A real percentage |
| Done | Before and after loudness, and a reveal-in-file-manager control |
| Failed | A short plain-language reason, the technical detail on request, and a retry control |
| Cancelled | Neutral styling (not an error), and a retry control |

A failed file never stops the rest of the batch.

### 4.4 Errors

Each failure maps to one plain-language message. The raw technical output is kept and shown only on request.

| Situation | Message | Offered action |
|---|---|---|
| Not an audio file, or a folder | Rejected at drop with a brief notice; never queued | None |
| Same file dropped twice | Ignored; the existing row is highlighted | None |
| File moved or deleted | "File was moved or deleted" | Retry |
| File cannot be read | "Can't read this file" | Retry |
| Output folder not writable | "Can't write to output folder" | Open settings |
| Disk full | "Not enough disk space" | Retry |
| Audio engine missing or broken | App-level error at launch, replacing the drop target | Reinstall |
| Anything else | "Processing failed" | Retry, details |

Closing the app while files are processing asks for confirmation first.

### 4.5 Out of scope for version 1

Waveform display, trimming or editing, metadata editing, playback, watched folders, command-line mode, per-file targets, recursing into dropped folders, and a user-facing control for parallelism.

## 5. Architecture decisions

These are settled. Each has its reason so you can apply it to cases this document does not list.

1. **Delegate audio processing to a proven engine, shipped inside the app.** The app must not depend on anything the user installs separately, and must pin the exact engine version so results are identical on every machine. Check the engine's licence fits how the app is distributed.
2. **Two-pass normalization to the EBU R128 loudness standard.** Measure first, then apply using the measurements. This gives better quality than a single pass, and the measurement gives the "before" number shown to the user.
3. **Separate the core from the interface.** Settings, the per-file pipeline, and the queue must work and be tested with no interface present. The interface is a thin layer on top.
4. **Bounded parallelism.** A small fixed pool of workers, at most half the machine's cores and never more than four, because the engine already uses multiple cores per file. Both passes for a file run on the same worker.
5. **Everything is cancellable.** Cancelling one file or the whole batch stops the underlying work promptly and removes any partly written output.
6. **One-way flow to the interface.** Workers report state changes as events. Only the interface layer changes what is on screen.
7. **Check before work.** Confirm the input is readable and the output location is writable before starting the expensive processing.
8. **Settings are safe to lose.** They live in the platform's standard per-user location, carry a version number, are written so a crash cannot corrupt them, and fall back to defaults if missing or unreadable. The app must never fail to launch because of its settings.
9. **A batch uses the settings in effect when each file was dropped.** Changing settings mid-batch affects only later drops.
10. **Keep a local log.** App version, platform, engine version, and the detail of every failure, with a size limit.
11. **Native build per platform, released together.** One tagged release produces an installable build for all three platforms from an automated pipeline. Where a platform expects signed apps, sign them, including the bundled engine.

## 6. Phases and review gates

Run the phases in order. A phase is finished only when its gate passes.

| Phase | Deliver | Gate |
|---|---|---|
| 0. Stack | Chosen language, interface toolkit, and audio engine, with reasons | One stack covers all three platforms, supports file drag-and-drop, ships as a small self-contained app, and satisfies decision 1 |
| 1. Settings | Load, save, defaults, validation | Tests cover round trip, missing file, corrupt file, and out-of-range values |
| 2. Engine integration | Run the engine, cancel it, read its measurements | A generated test tone is measured correctly; cancelling stops the engine process |
| 3. Per-file pipeline | Checks, both passes, output naming, error mapping, cleanup | Output measures at the target; every error in 4.4 is reachable by a test; cancelling leaves no partial file |
| 4. Queue | Worker pool, events, cancellation, duplicate handling | Tests prove the parallelism limit and event order, and pass under concurrency checking |
| 5. Interface | Both screens and all row states | The full flow in section 3 works by hand on each platform |
| 6. Hardening | Notifications, launch check, log, stress pass | Every item in section 7 passes |
| 7. Release | Bundled engine, packaging, automated release | A machine with no developer tools installs and runs each build |

Phases 1 to 4 have no interface. Do not start phase 5 until they pass.

## 7. Acceptance checks

The app is done when all of these hold on Windows, macOS, and Linux:

- Dropping one file with default settings produces a correctly normalized copy next to the original, with the original untouched.
- Dropping 40 files keeps the window responsive and ends with a correct summary.
- A file several hours long shows believable progress and cancels quickly.
- File names with spaces, non-Latin characters, and punctuation work.
- An empty or corrupt file fails with a plain message and does not stop the batch.
- A read-only output folder is reported before any processing starts.
- Dropping the same file twice queues it once.
- The reveal control selects the exact output file in the system file manager.
- Settings survive a restart; deleting the settings file restores defaults.
- Force-quitting mid-batch leaves no partial files and the next launch is clean.

## 8. How to delegate and review

- Give each worker one phase or one clearly bounded part of a phase. Include the relevant sections of this document, the gate it must pass, and the interfaces it must not change.
- Ask workers to report what they verified by running it separately from what they assumed.
- Have each phase reviewed by an agent that did not write it. The reviewer checks the gate, the principles in section 2, and the decisions in section 5, and runs the tests itself.
- Treat a worker's claim that tests pass as unverified until you or the reviewer has run them.
- Keep a decision log: each choice not dictated by this document, the reason, and the phase. Hand it to the owner with each phase report.

## 9. When to stop and ask the owner

Proceed on your own for anything reversible. Stop and ask before:

- Adding anything listed as out of scope, or dropping anything in section 4.
- Changing a default in 4.2 or a decision in section 5.
- Spending money or creating accounts, such as signing certificates or developer programs.
- Publishing a release.

## 10. What to report

After each phase, send the owner: gate result (pass or fail, with evidence), what was built, new entries in the decision log, and open risks. Lead with the result.
