# GPUI spike: results

Build plan §1a asks whether GPUI can carry the Loudnorm interface on Windows, macOS and Linux. This file records what was measured, what an agent could verify, and what still needs the owner's hands (see [`CHECKLIST.md`](CHECKLIST.md)).

> **Status: DRAFT.** Sections marked _PENDING_ are filled in once the local Linux test and the `spike.yml` run are done.

## What was built

`spikes/gpui-shell` is a standalone crate with its own workspace, `Cargo.toml` and `Cargo.lock`, excluded from the root workspace:

- `src/main.rs`: app setup, the Quit action (Cmd+Q / Ctrl+Q), and quit-when-last-window-closes. The `--demo`, `--exit-after <s>` and `--exit-after-first-frame` flags exist for CI.
- `src/shell.rs`: the window. It holds a full-window drop target (`on_drop::<ExternalPaths>` and `drag_over` hover styling), click-to-browse (`prompt_for_paths`), the queue, the one-screen settings view and the status line. Theme sync is `observe_window_appearance` → `Theme::sync_system_appearance`. The close confirmation is `on_window_should_close` → `window.prompt`. Reveal is `cx.reveal_path`.
- `src/queue.rs`: the fake queue, with every handoff §4.3 state on timers, a 2-worker pool, D-05 drop checks, dedupe with highlight, cancel all, retry, clear completed and the summary line. It is plain data with unit tests. The timer runs only while something is pending, so an idle window does no work.
- `src/notify.rs`: the batch-complete notification through `notify-rust`. It is sent only when `!window.is_window_active()`.
- `src/sidecar.rs` and `src/bin/ffmpeg.rs`: a placeholder `ffmpeg[.exe]`, resolved relative to the installed app. It runs `-version` and shows the result as "Engine: …".
- `packaging/*.toml`: cargo-packager configs for `.deb` + `.AppImage`, `.dmg` (arm64) and NSIS `.exe`.
- `.github/workflows/spike.yml`: builds and packages on 3 OSes, installs the packages, launches headless without a GPU, and uploads screenshots.

Every observable event is printed to stdout (`DROP path=…`, `HOVER`, `REVEAL`, `NOTIFY`, `CLOSE`, `FIRST_FRAME_MS=`, `GPU …`, `ENGINE …`), so tests can check behaviour instead of trusting screenshots.

## Crates (one lineage, crates.io only)

| Crate | Version | Notes |
|---|---|---|
| `gpui-kit` | `=0.11.0` | Longbridge's component library (formerly `gpui-component`) plus a facade over GPUI. Feature `gpui-fast`, a Longbridge fork, is **off**. |
| `gpui-pre` | `=0.3.14` (pinned by gpui-kit) | Crate description: "gpui-pre snapshot of zed@f126950". Published to crates.io by the gpui-kit maintainer, not the Zed team. Apache-2.0. |
| `gpui-pre-platform` | `=0.3.14` | Listed directly only to enable `wayland`: gpui-kit forwards `x11` alone. |
| `notify-rust` | `=4.19.0` | zbus on Linux (no libdbus), mac-notification-sys on macOS, WinRT toast on Windows. |
| `cargo-packager` (tool) | `0.11.8` | No prebuilt binaries are published, so CI runs `cargo install` (cached). |

Why not the official `gpui` crate: its latest crates.io release is `0.2.2` (2025-10-22). The newest component library that supports it is `gpui-component 0.5.1` (2026-02). Everything current, including the wgpu renderer on Linux, ships only as the `gpui-pre` snapshots. Mixing is not possible: `gpui-kit 0.11` pins `gpui-pre =0.3.14` exactly.

Dependency tree: 813 packages in `Cargo.lock`; about 504 runtime crates on Linux, 399 on macOS and 385 on Windows.

`cargo deny` with the repo's `deny.toml`:
- **sources:** ok. Everything comes from crates.io and no git dependencies are needed.
- **advisories:** ok.
- **licenses:** only `enum-iterator` / `enum-iterator-derive` (0BSD, permissive) would need adding to the allow list. Nothing in the GPUI tree is GPL. The spike's own placeholder licence was also flagged; adopting GPUI would need a `deny.toml` exception for the app crate.

## System packages

**To build (Arch).** The only missing package on a stock Arch box with `base-devel` was `libxkbcommon-x11`. The link step also uses `libxcb`, `libxkbcommon`, `freetype2` and `fontconfig`. Wayland and Vulkan are `dlopen`ed at runtime, so they are not needed at build time.

```
sudo pacman -S --needed base-devel libxkbcommon libxkbcommon-x11 libxcb freetype2 fontconfig
```

**To build (Ubuntu 24.04)**, as used in `spike.yml`:

```
sudo apt-get install pkg-config libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libfreetype-dev libfontconfig-dev
```

**To run.**
- A Vulkan driver or Mesa GL/EGL: `vulkan-icd-loader` plus `mesa` / `vulkan-swrast` on Arch, `libvulkan1 libegl1 mesa-vulkan-drivers` on Ubuntu. GPUI on Linux now renders through **wgpu 30** with Vulkan and GLES backends, and falls back to CPU adapters (lavapipe or llvmpipe).
- `libwayland-client` for Wayland sessions.
- Optional:
  - `xdg-desktop-portal` with a backend, for the file picker and for Reveal-with-selection.
  - A notification daemon, which any desktop has.

## §1a criteria

### 1. Drop delivers correct paths (non-Latin names), and the hover state shows

_PENDING:_ local Linux X11 test with a real Thunar drag under Xvfb, and a Wayland attempt (weston nested in Xvfb).

### 2. Reveal selects the exact file; notification and close prompt work

_PENDING._ How each platform does it:
- macOS reveal: `NSWorkspace selectFile:inFileViewerRootedAtPath:`. Windows: `SHOpenFolderAndSelectItems`. Both select the file.
- Linux reveal: XDG portal `OpenURI.OpenDirectory` with the file's fd; the portal then calls `FileManager1.ShowItems`. If no portal exists it falls back to `xdg-open <dir>`, which opens the folder without selecting the file.
- The close prompt is native on macOS and Windows. On Linux, GPUI draws its own in-window prompt.

### 3. Launches in a stock VM / CI runner without GPU passthrough

_PENDING:_ the `spike.yml` run. Linux uses Xvfb with lavapipe/llvmpipe, plus weston headless. Windows uses the runner's basic display adapter: GPUI's D3D11 path enumerates every DXGI adapter, including the WARP "Microsoft Basic Render Driver". macOS uses the runner as-is.

### 4. cargo-packager produces installable packages that bundle the sidecar

_PENDING._ Where the sidecar lands:

| Package | Sidecar location | How it is found |
|---|---|---|
| `.deb` | `/usr/lib/loudnorm-gpui-spike/ffmpeg` | `<exe dir>/../lib/<main>/ffmpeg` |
| `.AppImage` | `$APPDIR/usr/lib/loudnorm-gpui-spike/ffmpeg` | same |
| `.dmg` / `.app` | `Contents/MacOS/ffmpeg` (external binary, so a signing identity signs it too) | `<exe dir>/ffmpeg` |
| NSIS | `<install dir>\ffmpeg.exe` | `<exe dir>\ffmpeg.exe` |

### 5. Idle CPU near zero; binary size reasonable

_PENDING._

## Measurements

_PENDING:_ binary and package size per OS, idle CPU over 30 s on Linux, cold start per OS, and the headless launch result per OS.

## Known gaps and risks

- **Lineage and stability.** GPUI is pre-1.0. The current crates are third-party snapshots (`gpui-pre`, weekly). `gpui-kit` went from 0.6 to 0.11 in 12 weeks, with breaking changes. Upgrades will mean regular API churn. The official `gpui` crate on crates.io is 13 months behind.
- **No cross-checking from one OS.** `cargo check --target` for Windows or macOS fails on Linux in GPUI's build scripts: the Windows manifest needs `llvm-rc`, and the Metal shaders need Apple's toolchain. Every platform needs its own CI job, even for compile checks.
- **Linux deb and the sidecar.** cargo-packager puts external binaries in `/usr/bin`, so a sidecar named `ffmpeg` would collide with the distro package. The spike installs it under `/usr/lib/<app>/` as a resource instead. This applies to Tauri's `externalBin` too.
- **Windows sidecar console flash.** A GUI-subsystem app must spawn the engine with `CREATE_NO_WINDOW`. The spike does; the real engine code must too, under either UI choice.
- **Notifications.** `gpui-pre 0.3.14` also has a built-in `cx.show_system_notification` on all three OSes, which may replace `notify-rust`. On Windows, a toast needs an AppUserModelID. The NSIS installer registers the bundle identifier on the Start-menu shortcut, and the spike uses it only when it runs from the install dir.
- **Linux portals.** The file picker and Reveal-with-selection depend on `xdg-desktop-portal`. Minimal window-manager setups without a portal get no picker, and Reveal does not select the file.
- **Build cost.** A clean release build takes about 4 min on a 4-core VM. macOS CI minutes bill at 10×.

## Verdict

_PENDING._
