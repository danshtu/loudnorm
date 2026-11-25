# Brief SP: GPUI UI spike (throwaway)

**Profile:** UI Work · **Branch:** `track-sp-gpui-spike` · **Starts after:** S is merged · **Runs alongside:** P1, E · **Outcome:** decision D-12 (UI framework)

## Goal

Decide, with evidence, whether **GPUI** can carry the Loudnorm interface on Windows, macOS, and Linux. If it can't, the fallback is Tauri 2 + Svelte. This is a **throwaway prototype**: no core logic, no real audio. Write code that is quick and honest, and measure everything.

Read: `docs/briefs/README.md` (rules), build plan §1 and **§1a (the 5 pass criteria)**, and handoff §3 (user flow), §4.1 (screens), and §4.3 (row states).

**Docs:** Context7 is available to you.
- GPUI: `/websites/rs_gpui` (and `/websites/rs_gpui-pre` for the newer pre-release)
- The Longbridge component library: `/longbridge/gpui-kit`, formerly `gpui-component`

Check crates.io for the current crate names and versions, then **pin one exact, mutually compatible pair** of GPUI and component library. Use one lineage only: no community forks, and no mixing of crates.io and git sources.

## Deliver (only these paths)

- **`spikes/gpui-shell/`:** a standalone crate with its **own** `Cargo.toml` and `Cargo.lock`. It is excluded from the workspace. **Create it by hand, not with `cargo new`:** `cargo new` under `spikes/` rewrites the root workspace `members` list, and the root `Cargo.toml` must stay unchanged. Give it an empty `[workspace]` table so it is its own workspace. It contains:
  1. **Main window:** a full-window drop target. It uses OS file drop (`on_drop` with external paths) and shows a hover state while files are dragged over it. It also has a status line ("Target: −14 LUFS · Saving next to originals") and a click-to-browse action using `prompt_for_paths`.
  2. **Queue:** dropping files adds rows that animate through every handoff §4.3 state using timers:
     - Waiting: dimmed
     - Measuring: spinner and label
     - Normalizing: real-looking percentage
     - Done: before and after LUFS, and a **Reveal** button
     - Failed: a short message, a "details" toggle, and Retry
     - Cancelled: neutral styling, and Retry

     It has a summary line ("3 of 5 done, 1 failed") and the batch actions cancel all, clear completed, and open output folder. **The paths shown are the real dropped paths, including non-Latin names.**
  3. **Reveal:** reveals the actual dropped file with the platform reveal API (`reveal_path`), which proves it selects the exact file.
  4. **Settings view:** one screen, no tabs. It has a **number input** (custom LUFS), a **toggle** (notify), and a **select** (target preset), all from the component library. Values only live in memory.
  5. **Notification:** when the fake batch finishes **and the window is not focused**, it sends an OS notification (`notify-rust`).
  6. **Close confirmation:** closing the window while rows are active asks for confirmation (`window.prompt`) and only closes on confirm.
  7. **Theme:** follows the system light/dark appearance.
- **Sidecar proof:** bundle a placeholder executable named `ffmpeg[.exe]` (a tiny script or binary that prints a version line) with the app. At startup, resolve it relative to the installed app, the same way the real engine will be found. Show its output in the status line as "Engine: …".
- **`spikes/gpui-shell/packaging`:** `cargo-packager` config that produces `.deb` and `.AppImage` (Linux), `.dmg` (macOS arm64), and NSIS `.exe` (Windows), each containing the sidecar.
- **`.github/workflows/spike.yml`** (`workflow_dispatch` only):
  - builds the packages on all 3 OSes and uploads them as artifacts
  - **launches the app headless, with no GPU**, on each runner and uploads a screenshot:
    - Linux: Xvfb plus Mesa lavapipe, on X11 (and Wayland via `weston --backend=headless` if feasible)
    - Windows: the runner's WARP/basic display adapter
    - macOS: the runner as-is
  - Run it **at most 3 times**; the macOS minutes bill at 10×.
- **`spikes/gpui-shell/CHECKLIST.md`:** a step-by-step manual test the owner runs on their **Mac**, **Windows VM**, and **Linux** desktop. It covers:
  - installing the artifact, including the unsigned-app workaround (D-10)
  - dropping `tést 音楽 file (1).wav` style names
  - hovering
  - Reveal
  - the notification while unfocused
  - the close prompt
  - the settings inputs

  Each step has a pass/fail box and asks for a screenshot.
- **`spikes/gpui-shell/RESULTS.md`:** your measurements and verdict per §1a criterion. Include:
  - binary size and package size per OS
  - idle CPU over 30 s on Linux
  - cold start time
  - the result of the headless/no-GPU launch per OS
  - the system packages needed to build on Arch and on Ubuntu
  - known gaps

## Linux display policy (D-21)

**Wayland first, X11 as fallback.** Build with both GPUI backends, and evaluate Wayland as the primary Linux result: headless `weston` launch and screenshot, and portal-based reveal and file picker. X11 runs (Xvfb plus the real Thunar → app drag with `xdotool`) are the fallback check. On Wayland, the real drag of non-Latin names is an owner step in CHECKLIST.md, because Wayland forbids synthetic cross-app drags. RESULTS.md reports Wayland and X11 separately.

## Gate (run all of these yourself)

```
cd spikes/gpui-shell && cargo build --release && cargo clippy -- -D warnings
```

Plus all of the following:
- `spike.yml` run green with the packages and 3 screenshots; link it in your report
- the CHECKLIST.md and RESULTS.md files are written
- the Linux part of §1a criterion 1 (drop and paths) verified as far as is possible from an agent, for example a simulated drop is **not** acceptable as proof; say what still needs a human

If GPUI system dependencies are missing locally, stop and report the exact `pacman` package list (you cannot `sudo`).

Your report's verdict must say **"Recommend GPUI" or "Recommend Tauri"**, with the evidence for each §1a criterion and what still needs the owner's manual check.
