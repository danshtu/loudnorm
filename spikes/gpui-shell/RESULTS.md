# GPUI spike: results

Build plan §1a asks whether GPUI can carry the Loudnorm interface on Windows, macOS and Linux. This file records what was measured, what an agent could verify, and what still needs the owner's hands (see [`CHECKLIST.md`](CHECKLIST.md)). Linux follows **D-21: Wayland is the primary target, X11 the fallback**, and they are reported separately.

**Verdict:** **Recommend GPUI**, on condition that the owner's [`CHECKLIST.md`](CHECKLIST.md) passes on macOS, Windows 11 and GNOME/KDE Wayland. Every §1a check an agent can run passed: Linux Wayland and X11 in full, and the macOS and Windows runners for launch, packaging, sidecar and size. Per §1a, any owner-step failure means Tauri 2 + Svelte. The main non-§1a risk is GPUI's crate lineage and churn (see Known gaps).

## Summary per §1a criterion

| # | Criterion | Linux Wayland (primary) | Linux X11 (fallback) | macOS | Windows |
|---|---|---|---|---|---|
| 1 | File-manager drop gives exact paths (non-Latin); hover shows | **Pass (agent):** real Thunar → app drag in weston | **Pass (agent):** real Thunar → app XDND drag, 13/13 checks | Needs owner | Needs owner |
| 2 | Reveal selects the file; notification; close prompt | **Pass (agent):** all three | **Pass (agent):** all three | Needs owner | Needs owner |
| 3 | Launches without a GPU | **Pass (agent + CI):** llvmpipe; the compositor must provide `wl_seat` (see gaps) | **Pass (agent + CI):** llvmpipe on Xvfb | **Pass (CI):** `macos-26-arm64` runner as-is | **Pass (CI):** Hyper-V VM, "Microsoft Basic Render Driver" (WARP) |
| 4 | cargo-packager package installs and bundles the sidecar | **Pass:** `.deb` and `.AppImage` built and run | same packages | **Pass (CI):** `.dmg`, ad-hoc signed bundle and sidecar | **Pass (CI):** NSIS silent per-user install |
| 5 | Idle CPU near zero; binary size reasonable | **Pass:** 0.03 % idle; 44 MB binary (23 MB with LTO) | **Pass:** 0.33 % idle locally, 0.20 % on CI | Size: 20.1 MB binary, 8.0 MB `.dmg` (CI). Idle CPU: needs owner | Size: 27.0 MB exe, 7.8 MB installer (CI). Idle CPU: needs owner |

"Pass (agent)" means real OS-level input and real platform services, captured in logs and screenshots in [`evidence/linux-local/`](evidence/linux-local/). It does not mean synthetic GPUI events. In every case the owner should still repeat the check on a stock desktop (GNOME/Mutter and KDE/KWin), because the agent used weston and Thunar.

## Test environment

- **Local Linux:** an Arch VM with no GPU (AMD Ryzen 7 7735HS, 4 vCPU, 7 GB RAM). Software rendering only: Mesa 26.2.7 llvmpipe (LLVM 23.1.4) and lavapipe.
  - **Wayland:** `weston 15.0.1 --backend=x11` nested in Xvfb. Weston gets a real seat from Xvfb's pointer, so `xdotool` input reaches Wayland clients as compositor input. Also `weston --backend=headless --fake-seat`.
  - **X11:** Xvfb with no window manager.
  - **Session services:** a private D-Bus session with `xdg-desktop-portal` and `xdg-desktop-portal-gtk`, Thunar 4 (which provides `org.freedesktop.FileManager1`) and dunst.
- **CI:** [`spike.yml`](../../.github/workflows/spike.yml) run [45706970317](https://github.com/danshtu/loudnorm/actions/runs/45706970317) (`spike-run-1`, all 3 jobs green) and [45711475329](https://github.com/danshtu/loudnorm/actions/runs/45711475329) (`spike-run-2-linux`). The runners have no GPU:
  - `ubuntu-24.04`: Xvfb, and weston 13 on Mesa 25.2.8 llvmpipe.
  - `macos-latest` (image `macos-26-arm64`): as-is.
  - `windows-latest` (image `windows-2025`): its basic display adapter.

## §1a criteria in detail

### 1. Drop delivers exact paths, including non-Latin names, and hover shows

The test folder held `tést 音楽 file (1).wav`, `Ünïcödé — 日本語 mix.flac`, `привет мир.ogg`, `space & quote's [x].mp3`, `broken recording.wav`, `notes.txt` and the folder `a folder`. In Thunar I selected all 7 items and dragged them into the app with the pointer.

- **Wayland (primary): pass.** Thunar ran as a GTK Wayland client inside weston, the app as a GPUI Wayland client, and the transfer went over `wl_data_device` with `text/uri-list`.
  - The app logged `HOVER paths=7`, then `DROP count=7` with all 7 paths byte-exact and `exists=true`, then `DROP added=5 duplicates=0 rejected=2` (the folder and the `.txt`, per D-05).
  - Hover: the whole window gets a border and the drop zone tints. See `wayland/01-hover-thunar-drag.png` and `02-dropped.png`.
  - Caveat: this was weston. GNOME (Mutter) and KDE (KWin) Wayland still need the owner's CHECKLIST steps 5–6.
- **X11 (fallback): pass, and scripted.** `scripts/linux-x11-drop-test.sh` does a real Thunar → app XDND drag under Xvfb, driven by `xdotool`, with 13/13 checks passing: hover, 7 exact paths, rejections, the unfocused batch end, notify-rust, and the D-Bus `Notify` call. Anyone can re-run it with `./scripts/linux-x11-drop-test.sh`.
- **macOS and Windows:** needs the owner (CHECKLIST steps 5–6). GPUI reads `NSFilenamesPboardType` on macOS (a deprecated pasteboard type that still works), and on Windows uses an OLE drop target with `CF_HDROP` and `DragQueryFileW` (UTF-16 paths). No agent-side drag is possible on the CI runners.

### 2. Reveal selects the exact file; the notification and the close prompt work

- **Reveal on Wayland and X11: pass.**
  - The chain is GPUI `reveal_path` → portal `org.freedesktop.portal.OpenURI.OpenDirectory` (with the file's fd) → the portal calls `org.freedesktop.FileManager1.ShowItems(["file:///tmp/loudnorm-wl/t%C3%A9st%20%E9%9F%B3%E6%A5%BD%20file%20(1).wav"])`. That URI is the exact file. Thunar opened the folder with that file selected; see `04-reveal-selects-file.png` and `dbus.log`.
  - Gap found: if the portal does not export `OpenURI` (no working portal backend, as in a bare window-manager session), GPUI logs `Failed to open with dbus: A portal frontend implementing org.freedesktop.portal.OpenURI was not found` and falls back to `xdg-open <folder>`, which opens the folder **without** selecting the file. Stock GNOME and KDE ship the portal.
- **Notification on Wayland and X11: pass.** The batch finished while Thunar had focus (`window_active=false`), and notify-rust sent `Notify("Loudnorm GPUI Spike", "Batch finished", "3 of 5 done, 2 failed")`. It was captured on D-Bus and shown by dunst (`03-finished-notification.png`). The focused case sends nothing by design (`notify_enabled && !window_active`), but I did not exercise it separately; it is CHECKLIST step 10.3.
- **Close prompt on Wayland: pass.** The app's own client-side title bar close button (weston has no server-side decorations) → `on_window_should_close` → "Files are still processing / Closing cancels 3 unfinished file(s)". **Keep working** keeps the window, and **Cancel files and close** exits. With nothing pending, close exits at once.
- **Close prompt on X11: pass.** Ctrl+Q → the same prompt and the same two outcomes. On Linux, GPUI draws its own in-window prompt (`PlatformWindow::prompt` returns `None`). macOS uses `NSAlert` and Windows `TaskDialogIndirect`.
- **macOS and Windows:** needs the owner (CHECKLIST steps 9–11). Reveal uses `NSWorkspace selectFile:inFileViewerRootedAtPath:` on macOS and `SHOpenFolderAndSelectItems` on Windows, and both select the file.

**Also verified on Linux:**
- **Click-to-browse (Wayland and X11):** the portal `FileChooser.OpenFile`, a GTK dialog with our "Add" label. It returned the selected paths exactly, including the non-Latin names: 4 on X11, 2 on Wayland.
- **Settings (Wayland)**, all from gpui-component:
  - Select: Podcast and Custom.
  - NumberInput: typed `-18.5`, and the `+` stepper moved it to −18.0, so the status line read "Target: −18 LUFS".
  - Switch: notify off.
- **Theme (Wayland):** it follows the system live. Portal `org.freedesktop.appearance color-scheme` set to prefer-dark, then back, gave `APPEARANCE Dark`, then `Light` (`08-dark-theme.png`).
- **Client-side title bar (Wayland):** drags the window.

### 3. Launches without a GPU (stock VM / CI runner)

- **Linux, local: pass on every path tried.** GPUI's wgpu renderer picked **llvmpipe (GL/EGL), reported as `is_software_emulated: true`**.
  - **Wayland:** `weston --backend=headless` **panics** in GPUI with `Wayland compositor does not provide wl_seat` (`gpui-pre-linux` `platform.rs:381`). It works with `--fake-seat`, and on nested weston. Real desktops always have a seat, so this only matters for headless test setups.
  - **X11:** Xvfb works.
- **CI, Linux (`ubuntu-24.04`, Mesa 25.2.8 llvmpipe):**
  - **X11:** the installed `.deb` on Xvfb → first frame, `GPU … llvmpipe … is_software_emulated: true`, a clean exit, and the screenshot `screenshot-linux-x11.png`. The first launch on a fresh runner took 1740 ms; later launches took 116–127 ms.
  - **Wayland:** run 2 recorded both cases. Plain `weston --backend=headless` (weston 13 has no seat and no `--fake-seat`): GPUI **panics**, `Wayland compositor does not provide wl_seat`, exit 101. weston 13's X11 backend nested in Xvfb, still with no GPU: the installed `.deb` launched with a first frame at 106 ms, `llvmpipe … is_software_emulated: true`, `ENGINE ok path=/usr/lib/loudnorm-gpui-spike/ffmpeg`, and a clean exit (`screenshot-linux-wayland.png`).
- **CI, macOS (`macos-26-arm64`, runner as-is):** the bundle launched from the `.dmg` copy and rendered through Metal (`screenshot-macos.png`). `gpu_specs()` returns `None` on macOS.
- **CI, Windows (`windows-2025`, a Hyper-V VM whose only display adapter is "Microsoft Hyper-V Video"):** GPUI's D3D11 renderer picked **"Microsoft Basic Render Driver"**, which is WARP, a software rasterizer. It launched from the install dir and rendered (`screenshot-windows.png`).

### 4. cargo-packager produces installable packages that bundle the sidecar

| Package | Sidecar location | Resolved at runtime (`Engine: …` line) |
|---|---|---|
| `.deb` | `/usr/lib/loudnorm-gpui-spike/ffmpeg` (`-rwxr-xr-x`) | **Local:** ran the extracted package → `ENGINE ok path=…/usr/lib/loudnorm-gpui-spike/ffmpeg`. **CI:** `apt-get install ./…deb` on `ubuntu-24.04`, launched from `/usr/bin` → `ENGINE ok path=/usr/lib/loudnorm-gpui-spike/ffmpeg` |
| `.AppImage` | `$APPDIR/usr/lib/loudnorm-gpui-spike/ffmpeg` | **Local:** ran the extracted AppRun → `ENGINE ok`. **CI:** the extracted AppRun on `ubuntu-24.04` → `ENGINE ok path=…/squashfs-root/usr/lib/loudnorm-gpui-spike/ffmpeg` |
| `.dmg` | `Loudnorm GPUI Spike.app/Contents/MacOS/ffmpeg` | **CI:** mounted the `.dmg`, copied the `.app` out and launched it → `ENGINE ok path=…/Loudnorm GPUI Spike.app/Contents/MacOS/ffmpeg` |
| NSIS `.exe` | `%LOCALAPPDATA%\Loudnorm GPUI Spike\ffmpeg.exe` | **CI:** `setup.exe /S` → `%LOCALAPPDATA%\Loudnorm GPUI Spike\{loudnorm-gpui-spike.exe, ffmpeg.exe, uninstall.exe}`. Launched from there → `ENGINE ok path=\\?\C:\Users\runneradmin\AppData\Local\Loudnorm GPUI Spike\ffmpeg.exe` |

Packaging notes:
- **Linux .deb collision:** cargo-packager puts `binaries` and `external-binaries` in `/usr/bin`. A sidecar named `ffmpeg` there would collide with the distro `ffmpeg` package, so the spike ships it as a resource under `/usr/lib/<app>/`. The same applies to Tauri's `externalBin` in a `.deb`.
- **AppImage strip:** linuxdeploy's bundled `strip` fails on newer system libraries (`unknown type [0x13] section .relr.dyn` on Arch). `NO_STRIP=1` is needed. linuxdeploy also patches the sidecar's rpath (+3 KB), which is harmless.
- **AppImage libraries:** the AppImage bundles `libxkbcommon(-x11)`, `libxcb-xkb`, `libXau` and `libXdmcp`. Vulkan, GL and Wayland come from the host at runtime (`dlopen`).
- **macOS signing:** cargo-packager with `signing-identity = "-"` **ad-hoc signs the bundle and the sidecar** (D-10). `codesign` reports `flags=0x10002(adhoc,runtime)` for both, and `--verify --deep --strict` gives "valid on disk". No fallback was needed. Notarization was skipped (no credentials).

### 5. Idle CPU and binary size

| Measure | Linux Wayland | Linux X11 | macOS (CI) | Windows (CI) |
|---|---|---|---|---|
| Idle CPU, empty window, 30 s | **0.03 %** (1 tick of 3000) | **0.33 %** locally (10 ticks); **0.20 %** on CI `ubuntu-24.04` (6 ticks) | not measured (owner: CHECKLIST step 13) | not measured (owner) |
| RSS, idle | 183 MB* | 160 MB* locally; 176 MB* on CI | — | — |
| CPU while the spinner animates (a Measuring row) | 64 % of one core* | — | — | — |
| Cold start, process start → first frame (5 runs) | 87–94 ms locally | 85–87 ms locally; 105–127 ms on CI | 208–238 ms (the first launch on a fresh runner: 1507 ms) | 103–132 ms (first launch: 1076 ms) |
| Wall time to exit after first frame | 124–131 ms | 119–123 ms | 289–342 ms | 169–332 ms |
| App binary (release, stripped) | 44.05 MB (x86_64) | same | 20.06 MB (arm64) | 26.99 MB (x64) |
| App binary, size-optimized (fat LTO, `opt-level=s`, `panic=abort`) | 22.89 MB (x86_64 Linux; 4 min 12 s build) | | | |
| Placeholder sidecar | 0.34 MB | | | |
| Package | `.deb` 16.76 MB, `.AppImage` 16.32 MB | | `.dmg` 7.99 MB | NSIS 7.76 MB |
| Clean release build | 4 min 11 s (4 vCPU) | | 2 min 08 s (`macos-26-arm64`) | 14 min 44 s (`windows-2025`) |

\* Measured with **software rendering** (llvmpipe), which rasterizes on the CPU. An idle window does no work: the queue timer stops when nothing is pending and GPUI draws only on change. While an animation runs (the Measuring spinner), llvmpipe redraws the window each frame, which costs most of a core on a no-GPU VM. On a real GPU this is small. If no-GPU VMs matter, the real app should use a static or low-rate Measuring indicator.

Context for size: the build plan expects a Tauri binary of about 5–10 MB, but a Tauri AppImage of 70 MB or more, because it bundles WebKitGTK. GPUI's binary is larger (it embeds its renderer, text stack and component library). Its Linux packages are smaller, because there is no web engine to bundle.

## Crates (one lineage, crates.io only)

| Crate | Version | Notes |
|---|---|---|
| `gpui-kit` | `=0.11.0` | Longbridge's component library (formerly `gpui-component`) plus a facade over GPUI. Feature `gpui-fast`, a Longbridge fork, is **off**. |
| `gpui-pre` | `=0.3.14` (pinned by gpui-kit) | Crate description: "gpui-pre snapshot of zed@f126950". Published to crates.io by the gpui-kit maintainer, not the Zed team. Apache-2.0. |
| `gpui-pre-platform` | `=0.3.14` | Listed directly only to enable `wayland`: gpui-kit forwards `x11` alone. |
| `notify-rust` | `=4.19.0` | zbus on Linux (no libdbus), mac-notification-sys on macOS, WinRT toast on Windows. |
| `log` | `0.4` | Already in the tree; lets the spike print GPUI's own warnings. |
| `cargo-packager` (tool) | `0.11.8` | No prebuilt binaries are published, so CI runs `cargo install` (cached). |

Why not the official `gpui` crate: its latest crates.io release is `0.2.2` (2025-10-22). The newest component library that supports it is `gpui-component 0.5.1` (2026-02). Everything current, including the wgpu renderer on Linux, ships only as the `gpui-pre` snapshots. Mixing is not possible: `gpui-kit 0.11` pins `gpui-pre =0.3.14` exactly.

Dependency tree: 813 packages in `Cargo.lock`; about 504 runtime crates on Linux, 399 on macOS and 385 on Windows.

`cargo deny` with the repo's `deny.toml`:
- **sources:** ok. Everything comes from crates.io and no git dependencies are needed.
- **advisories:** ok.
- **licenses:** only `enum-iterator` / `enum-iterator-derive` (0BSD, permissive) would need adding to the allow list. Nothing in the GPUI tree is GPL.

## System packages

**To build (Arch).** The only missing package on a stock `base-devel` box was `libxkbcommon-x11`. The link step uses `libxcb`, `libxkbcommon` and `libxkbcommon-x11`; `ldd` on the binary shows only these plus libc.

```
sudo pacman -S --needed base-devel libxcb libxkbcommon libxkbcommon-x11
```

**To build (Ubuntu 24.04)**, as used in `spike.yml`:

```
sudo apt-get install pkg-config libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libfreetype-dev libfontconfig-dev
```

**To run.** `.deb` Depends: `libxcb1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libegl1 | libvulkan1`.
- A Vulkan or GL/EGL driver; Mesa is enough.
- For the file picker and Reveal-with-selection, an `xdg-desktop-portal` with a backend (GNOME, KDE, GTK). Desktops ship these.

**Headless test setup (Arch)**, what this spike used:

```
mesa vulkan-swrast vulkan-icd-loader xorg-server-xvfb weston xdotool imagemagick thunar dunst noto-fonts-cjk xdg-desktop-portal xdg-desktop-portal-gtk xdg-utils
```

## Known gaps and risks

- **Lineage and stability.** GPUI is pre-1.0. The current crates are third-party snapshots (`gpui-pre`, weekly, published by Longbridge). `gpui-kit` went from 0.6 to 0.11 in 12 weeks, with breaking changes. Upgrades will mean regular API churn. The official `gpui` crate on crates.io is 13 months behind.
- **Wayland without `wl_seat` panics** instead of failing gracefully. This hits only headless or odd compositors, but it is a crash.
- **Portal dependency on Linux.** Reveal-with-selection and the file picker need `xdg-desktop-portal` with `OpenURI` and `FileChooser`. Without them, Reveal opens the folder unselected and Browse fails. GPUI's errors go through `log`, so the real app must install a logger (the spike prints them to stderr).
- **Client-side decorations.** On compositors without server-side decorations (GNOME, weston), the app draws its own title bar via gpui-component's `TitleBar`. It works (drag, close, prompt), but its look is GPUI's, not Adwaita's.
- **Software rendering cost** while animating: see the footnote under §5.
- **No cross-checking from one OS.** `cargo check --target` for Windows or macOS fails on Linux in GPUI's build scripts: the Windows manifest needs `llvm-rc`, and the Metal shaders need Apple's toolchain. Each OS needs its own CI job, even for compile checks, and macOS minutes bill at 10×.
- **Binary size.** 44 MB stripped for a small app, since the component library brings a lot (editor, charts, and more). Fat LTO with `opt-level=s` gets 22.89 MB (x86_64 Linux; 4 min 12 s build).
- **Windows sidecar console flash.** A GUI-subsystem app must spawn the engine with `CREATE_NO_WINDOW`; the spike does. This applies under either UI choice.
- **Notifications.** `gpui-pre 0.3.14` also has `cx.show_system_notification` on all three OSes, which may replace `notify-rust`. On Windows, a toast needs the AppUserModelID that the NSIS installer registers on the Start-menu shortcut. On macOS, notify-rust uses the deprecated `NSUserNotification`. The notification is only agent-verified on Linux; on macOS and Windows it is an owner step.
- **Fonts.** On a minimal Linux install, GPUI warns that `.SystemUIFont` and "DejaVu Sans Mono" are missing, then falls back. CJK needs a system CJK font, such as `noto-fonts-cjk`.

## Still needs the owner (CHECKLIST.md)

- macOS and Windows: everything interactive (drop, hover, reveal, notification, close prompt, settings, theme, IME), plus install with the unsigned-app workaround.
- Linux on **GNOME Wayland and KDE Wayland** (not just weston): drop from Files/Dolphin, Reveal selecting in Files/Dolphin, the notification, and the CSD title bar look. Also X11 under a real window manager.
- Typing in the number input with a non-US layout or an IME.

## Evidence

- [`evidence/linux-local/wayland/`](evidence/linux-local/wayland/): screenshots 01–08, the app logs (drop, notification, reveal, settings, browse, close prompt, theme) and the D-Bus captures (`Notify`, `OpenDirectory` → `ShowItems`, `FileChooser.OpenFile`).
- [`evidence/linux-local/x11/`](evidence/linux-local/x11/): the same for X11.
- [`evidence/ci/`](evidence/ci/): the CI screenshots and key logs, copied from the artifacts (which expire after 14 days).
- CI artifacts: `spike-linux`, `spike-macos` and `spike-windows`, holding the packages, logs and screenshots from run [45706970317](https://github.com/danshtu/loudnorm/actions/runs/45706970317) (`spike-run-1`, all 3 jobs green) and [45711475329](https://github.com/danshtu/loudnorm/actions/runs/45711475329) (`spike-run-2-linux`).
