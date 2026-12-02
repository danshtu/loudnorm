# Brief P5: Interface (GPUI)

**Profile:** UI Work · **Branch:** `phase-5-interface` · **Starts after:** P1–P4 merged (done) and D-12 decided (GPUI) · **Blocks:** P6

## Goal

Build the real Loudnorm app: a thin GPUI layer over `loudnorm-core`. Deliver both screens (main and settings) and every queue-row state, wired to the real queue and engine. The handoff §3 flow must work by hand on each platform. No new core logic: the interface only shows state and calls core methods (handoff decisions 3 and 6).

Read:
- `docs/briefs/README.md` (rules) and **`docs/briefs/BACKLOG.md` → "P5: interface"**, which is part of this brief
- handoff §2, **§3 (user flow), §4.1 (screens), §4.2 (settings), §4.3 (row states), §4.4 (errors)**, §4.5 (out of scope) and §5 decisions 3, 6, 8 and 9
- build plan §1 (stack, D-12) and §5 Phase 5
- `docs/decision-log.md`, especially:
  - D-10 (unsigned) and D-11 (identity)
  - D-12 (GPUI pins)
  - D-16 (`sanitized`), D-21 (Wayland first), D-27 (`limited_by_peak` hint), D-34 (estimates), D-35 (overwrite warning text)
  - D-39 to D-41 (queue API, protection, broken engine)

**Reuse the spike.** `spikes/gpui-shell` on branch `track-sp-gpui-spike` already solved several platform details. Read its `src/`, `RESULTS.md` and `owner-results/macos.md`, and **port** what applies. Don't import the crate itself; it stays a throwaway.
- sidecar path resolution: `Contents/MacOS/` on macOS, next to the `.exe` on Windows, `/usr/lib/loudnorm/` for Linux packages, plus the AppImage layout
- the startup guard (no display server, no GPU or software renderer, a Wayland compositor without a seat → a clear message and exit, with X11 fallback)
- reduced motion on software renderers
- `dunce` for Windows paths
- close-prompt handling (window close and Cmd+Q / Ctrl+Q)
- the `cargo-packager` config

**Docs:** use Context7 (GPUI `/websites/rs_gpui-pre`, GPUI Kit `/longbridge/gpui-kit`) and the pinned sources in `~/.cargo/registry`.

## Deliver (only these paths)

- **`app/`:** a new workspace member, binary crate `loudnorm` (package name `loudnorm-app`).
  - **Dependencies:** `loudnorm-core`, `gpui-pre =0.3.14`, `gpui-kit =0.11.0`, `tokio`, `dunce`, `log` plus a minimal stderr logger. The full log file is P6.
  - **Structure:** `main.rs` (the launch sequence), `view_model.rs` (pure, no GPUI types; reduces `Event`s into row state), `views/` and `platform.rs` (sidecar paths, startup guard).
  - **`app/packaging/`:** the `cargo-packager` config. Sidecars are copied from `engine/bin/<triple>/`.
- **Root `Cargo.toml`:** add `app` to the workspace members.
- **`deny.toml`:** add `0BSD` to `allow` (D-12 reviewer note) and a `licenses.exceptions` entry for `loudnorm-app`. Nothing else.
- **`.github/workflows/app-build.yml`:** `workflow_dispatch` plus `app-build-*` tag pushes. It runs `xtask fetch-engine` for each target, then builds the 3 OS packages and uploads them as artifacts. It also launches each package headless and takes a screenshot, as `spike.yml` did. **At most 3 runs**, because macOS minutes bill at 10×.
- **`ci.yml`:** make sure the new crate builds and its tests run on all 3 OSes. Install GPUI's Linux build deps on the Linux runner, the same list the spike used.
- **`app/CHECKLIST.md`:** the owner's manual P5 gate checklist (see the gate).

## Requirements

1. **Launch sequence** (BACKLOG P5, D-39), in this order:
   1. Startup guard.
   2. `instance::acquire(app_data_dir)`. On `AlreadyRunning`, bring the existing window forward if feasible; otherwise show a short message and exit. On `Io`, log it and continue without a journal (decision 8).
   3. `InstanceLock::recover(journal_path, bundled_ffmpeg)`.
   4. Build `FfmpegEngine` with the bundled sidecar paths and `.with_spawn_observer(journal)`.
   5. Run `self_check()`. On failure, show the **app-level engine error view** in place of the drop target: "Loudnorm's audio engine is missing or damaged. Reinstall Loudnorm." with the technical detail on request (§4.4).
   6. Create `Queue::with_config(QueueConfig { workers: default_workers(), journal })` inside a tokio runtime owned by the app.
   7. Forward queue events to the UI thread.
   8. On exit, `close()` the queue before the runtime drops.
2. **Settings:**
   - Load with `SettingsStore::at_default_location().load()`, and show a non-blocking notice if there were warnings.
   - **Every change autosaves** (§4.1: no Save button), debounced, after `Settings::sanitized()` (D-16). Save errors appear as a quiet inline notice and never block the app.
   - A drop takes an `Arc<Settings>` snapshot of the current settings (decision 9).
3. **Main window, idle (§4.1):**
   - The whole window is the drop target, with a hover state.
   - A status line shows the active target and where files will be saved, for example "Target: −14 LUFS (Streaming) · Saving next to the originals".
   - A settings control.
   - A **one-time dismissible note explaining the defaults**. Dismissing it sets `defaults_note_dismissed` and persists.
   - Clicking the drop area opens the file picker (`prompt_for_paths`, multiple files).
4. **Main window, working (§4.1):**
   - The drop target shrinks but stays usable.
   - The queue shows one row per file.
   - A summary line from `Summary`: "3 of 5 done, 1 failed", plus cancelled and skipped counts when non-zero.
   - Batch actions: **Cancel all**, **Clear completed**, **Open output folder** (the folder of the most recent output).
   - Drop rejections show a brief notice, for example "2 skipped (folders or not audio)", using `RejectReason::message()`. **Duplicates highlight the existing row** (`Event::Highlight`).
5. **Row states (§4.3), all of them:**

   | State | What the row shows |
   |---|---|
   | Waiting | dimmed |
   | Measuring | an activity indicator and the label "Measuring…", so a long file doesn't look frozen |
   | Normalizing | a **real percentage** with a bar |
   | Verifying | a label (D-32/34) |
   | Done | before → after LUFS; "≈" plus a tooltip when `after_is_estimate`; a hint "limited by the peak ceiling" when `limited_by_peak` (D-27); a **Reveal** button that selects the exact output file |
   | Failed | the plain message from `Failure`, **Details** (the raw detail, in a named monospace font; the spike found no generic "monospace" alias on macOS), and the offered action: **Retry**, or **Open settings** for "Can't write to output folder" |
   | Cancelled | neutral styling (not an error) and **Retry** |
   | Skipped | neutral styling, with the reason |

   Reduced motion on software renderers, as ported from the spike.
6. **Settings screen (§4.1, §4.2):** one screen, no tabs, autosave.
   - **Loudness target:** Streaming −14, Podcast −16, Broadcast −23, or Custom (a number input, −70…−5).
   - **Advanced, collapsed:** true peak ceiling (−9…0) and loudness range (1…50).
   - **Save location:** next to the original, or a fixed folder with a folder picker.
   - **File naming:** the suffix as a text field, with a live "Saved as: song_normalized.wav" preview. Or **Overwrite the original**, which needs a **confirmation warning with the D-35 text** before it is enabled.
   - **Name conflict:** rename with a counter, overwrite, or skip.
   - **Output format:** same as input, or lossless (FLAC).
   - **Start on drop** on/off. When off, a **Start** button appears, which calls `Queue::start()`.
   - **Notify when batch completes** on/off. The toggle only stores the setting in P5; the notification itself is P6.
7. **Close confirmation (§4.4):** closing the window or quitting (Cmd+Q, Ctrl+Q, Alt+F4) while files are active or waiting asks first: "Files are still processing" → **Cancel files and close** / **Keep working**. On close: `queue.close(grace 3 s)`, then exit. With nothing running, it quits immediately.
8. **EngineBroken during a batch (D-41):** switch to the app-level engine error view. The rows stay visible under it, and nothing new starts.
9. **Look and feel:** a modern, calm, native-feeling design that follows the system light/dark theme live. Keyboard accessible: tab order, Enter and Space on buttons, Esc closes Settings. Text is legible at 200% scaling. Use `gpui-kit` components where they fit.
10. **Out of scope (§4.5 and later phases):** notifications, the log file, the stress pass and the launch-check polish beyond requirement 1 (P6); signing and release (P7). Nothing from §4.5.

## Gate

Run these yourself:

```
cargo xtask fetch-engine
CI=true cargo nextest run --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses advisories bans sources
cargo build --release -p loudnorm-app
```

Plus all of the following:
- **View-model tests:** every `Event` sequence the queue can emit, including duplicates, rejections, `EngineBroken`, retry, clear and the `Summary` texts. They map to the right row states and labels.
- **Real end to end on Linux (agent):** under Wayland (nested weston, as in the spike) and X11 (Xvfb), install the built `.deb` or AppImage and **really drag** real audio files (generated with `cargo xtask gen-fixtures`, with non-Latin names) from Thunar into the app. The handoff §3 flow must complete:
  - the outputs are next to the originals and re-measure at −14 ±0.5 LU
  - Reveal selects the exact file
  - a corrupt file fails with "Can't read this file" without stopping the batch
  - the close prompt works

  Attach screenshots and log lines.
- **One green `app-build.yml` run** on all 3 OSes, with packages and headless screenshots.
- **`app/CHECKLIST.md`** for the owner: the handoff §3 flow on macOS and the Windows VM using the run's artifacts, including the unsigned workarounds (D-10). The lead decides the gate after the owner runs it.
