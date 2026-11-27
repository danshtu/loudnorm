# GPUI spike: results

Build plan §1a asks whether GPUI can carry the Loudnorm interface on Windows, macOS and Linux. This file records what was measured, what an agent could verify, and what still needs the owner's hands (see [`CHECKLIST.md`](CHECKLIST.md)). Linux follows **D-21: Wayland is the primary target, X11 the fallback**, and they are reported separately.

**Verdict: Recommend GPUI**, on condition that the owner's [`CHECKLIST.md`](CHECKLIST.md) passes on macOS, Windows 11 and GNOME/KDE Wayland.
- Every §1a check an agent can run passed: Linux Wayland and X11 in full, and the macOS and Windows runners for launch, packaging, sidecar and size.
- The crates.io sources match their upstreams (see Supply chain).
- Per §1a, any owner-step failure means Tauri 2 + Svelte.
- The main risk outside §1a is GPUI's crate lineage and churn (see Lineage).

## Summary per §1a criterion

| # | Criterion | Linux Wayland (primary) | Linux X11 (fallback) | macOS | Windows |
|---|---|---|---|---|---|
| 1 | File-manager drop gives exact paths (non-Latin); hover shows | **Pass (agent):** real Thunar → app drag in weston | **Pass (agent):** scripted real XDND drag from Thunar, 14/14 checks | Needs owner | Needs owner |
| 2 | Reveal selects the file; notification; close prompt | **Pass (agent):** all three | **Pass (agent):** all three | Needs owner | Needs owner |
| 3 | Launches without a GPU | **Pass (agent + CI run 2/3):** llvmpipe. The compositor must provide `wl_seat`; otherwise the app now falls back to X11 or exits with code 2 | **Pass (agent + CI):** llvmpipe on Xvfb | **Pass (CI):** runner as-is | **Pass (CI):** WARP ("Microsoft Basic Render Driver") |
| 4 | cargo-packager package installs and bundles the sidecar | **Pass (agent + CI):** `.deb` (installed with apt on CI) and `.AppImage` | same packages | **Pass (CI):** `.dmg`, ad-hoc signed bundle and sidecar | **Pass (CI):** NSIS silent per-user install |
| 5 | Idle CPU near zero; binary size reasonable | **Pass:** 0.03 % idle; 44 MB binary (23 MB size-optimized) | **Pass:** 0.4 % idle locally, 0.2 % on CI | Size **pass** (20 MB binary, 8 MB `.dmg`); idle CPU needs owner | Size **pass** (27 MB exe, 7.8 MB installer); idle CPU needs owner |

"Pass (agent)" means real OS-level input and real platform services, captured in logs and screenshots in [`evidence/linux-local/`](evidence/linux-local/). It does not mean synthetic GPUI events. The owner should still repeat the checks on a stock desktop (GNOME/Mutter and KDE/KWin), because the agent used weston and Thunar.

## Test environment

- **Local Linux:** an Arch VM with no GPU (AMD Ryzen 7 7735HS, 4 vCPU, 7 GB RAM). Software rendering only: Mesa 26.2.7 llvmpipe (LLVM 23.1.4) and lavapipe.
  - **Wayland:** `weston 15.0.1 --backend=x11` nested in Xvfb. Weston gets a real seat from Xvfb's pointer, so `xdotool` input reaches Wayland clients as compositor input. Also `weston --backend=headless --fake-seat`.
  - **X11:** Xvfb with no window manager.
  - **Session services:** a private D-Bus session with `xdg-desktop-portal` and `xdg-desktop-portal-gtk`, Thunar 4.20 (which provides `org.freedesktop.FileManager1`) and dunst.
- **CI:** [`spike.yml`](../../.github/workflows/spike.yml). The runners have no GPU.
  - Images: `ubuntu-24.04` (Xvfb, and weston 13 on Mesa 25.2.8 llvmpipe), `macos-latest` = `macos-26-arm64` (as-is), `windows-latest` = `windows-2025` (a Hyper-V VM).
  - [Run 1](https://github.com/danshtu/loudnorm/actions/runs/45706970317) (`spike-run-1`): all 3 OSes green. **Its Wayland step failed and was tolerated** (`continue-on-error`): weston 13 has no `--fake-seat`. Run 1 has no real CI Wayland launch.
  - [Run 2](https://github.com/danshtu/loudnorm/actions/runs/45711475329) (`spike-run-2-linux`): Linux only. **The first real CI Wayland launch**, as a hard check.
  - [Run 3](https://github.com/danshtu/loudnorm/actions/runs/45721134408) (`spike-run-3`): all 3 OSes, after this round's changes. **Green on all 3 OSes**, with packages and 4 screenshots (Linux X11, Linux Wayland, macOS, Windows). The Wayland launch and the startup guard are hard checks, not `continue-on-error`.

## Supply chain: do the crates.io packages match upstream?

Checked with [`scripts/verify-supply-chain.sh`](scripts/verify-supply-chain.sh), which does a sparse, shallow fetch of each upstream and diffs it against `~/.cargo/registry/src`. The full output is in [`evidence/supply-chain.txt`](evidence/supply-chain.txt).

**`gpui-pre-*` 0.3.14 vs `zed-industries/zed@f126950`** (`f126950f9d3b…`, 2026-11-22). The full SHA is recorded in each crate's `[package.metadata.gpui-pre] zed-rev`.

- **15 of the 20 crates are byte-identical** to their upstream directories: `collections`, `derive_refineable`, `http_client`, `gpui_ios`, **`gpui_linux`**, **`gpui_macos`**, **`gpui_platform`**, `refineable`, `scheduler`, `gpui_shared_string`, `sum_tree`, `gpui_util`, **`gpui_windows`**, `ztracing` and `ztracing_macro`.
- **5 crates differ.** Every changed file starts with a `// Modified for gpui-pre (snapshot of zed@f126950): …` comment, and none of the changes is a red flag:
  - `gpui-pre-wgpu`: 3 files. Upstream Zed pins `wgpu` to git revision `cddb2f5d`; the snapshot uses crates.io `wgpu 30.0.1`. To compile against it, it drops the `default_queue` field from the device descriptor (2 places) and uses `format.is_srgb()` instead of `format.has_srgb_suffix()` when choosing the surface format.
  - `gpui-pre`: `action.rs` only. The `actions!` macro derives `$crate::Action` instead of `gpui::Action`.
  - `gpui-pre-macros`: every proc-macro entry point is wrapped in `gpui_pre_facade_paths::rewrite`. This new module rewrites `gpui::` / `gpui_platform::` paths in macro output to the `gpui-kit` facade. It works at compile time only and does no I/O beyond `proc_macro_crate` reading `Cargo.toml`. Its header says it is "injected by gpui-kit's `script/bump-gpui.ts`", which exists at tag `v0.11.0` and documents the whole publishing process.
  - `gpui-pre-apple`: its `build.rs` reads the GPUI sources for shader stitching from `vendor/gpui` instead of `../gpui`. The 5 vendored files are byte-identical to upstream `crates/gpui/src`.
  - `gpui-pre-web`: only `examples/` is left out.
- **Manifests:** renamed to `gpui-pre-*`, workspace values inlined, metadata added.
- **Dependencies:** the real divergence is in the dependencies. Upstream pins some to git revisions; crates.io cannot, so the snapshot uses crates.io releases:
  - `wgpu` (git) → `30.0.1`
  - `async-task` (git) → `4.7.1`
  - Zed's `font-kit` fork → `zed-font-kit 0.14.1-zed`, published by the Zed team
  - Zed's `oo7` fork → upstream `oo7 0.6.0`
  - Zed's `scap` fork → `zed-scap` (not built)
  - The publishing script also drops optional git-only dependencies together with their features.
  - **This exact combination is not what Zed itself ships or tests.**
- `gpui-pre-reqwest` (a snapshot of Zed's reqwest fork) is in `Cargo.lock` but not in any target's build graph.
- The Longbridge fork `gpui-fast` is also in `Cargo.lock`, because Cargo records optional dependencies, but no target builds it.

**gpui-kit 0.11.0 crates vs `longbridge/gpui-kit@e97fe43`** (= tag `v0.11.0`, the commit recorded in every package's `.cargo_vcs_info.json`):
- `gpui-kit`, `gpui-component-macros` and `gpui-kit-assets` (1,849 files) are byte-identical.
- `gpui-component` differs only by an added `README.md`, identical to the repo root README.
- `gpui-base` differs only by its left-out `examples/`.

## Lineage (crates.io, checked 2026-11-25)

- **`gpui-pre` family:** first published **2026-09-03**. 21 crates, 293 versions in total, **all published by one account (`huacnlee`)**, which is also each crate's only owner.
- **Release cadence:** a new snapshot every week (0.3.0 → 0.3.14, 2026-09-03 → 2026-11-23).
- **gpui-kit / gpui-component:** a new 0.x minor, which is breaking under semver, every 1–3 weeks: 0.6 on 09-03, 0.7 on 09-28, 0.8 on 10-19, 0.9 on 11-02, 0.10 on 11-16 and 0.11 on 11-23. Same single publisher.
- **The official `gpui` crate** (Zed team) was last released as **0.2.2 on 2025-10-22**. The newest component library that supports it is `gpui-component 0.5.1`.
- The `zed-font-kit`, `zed-xim` and `zed-scap` dependencies are published by the Zed team (`github:zed-industries:crates-io`).

## §1a criteria in detail

### 1. Drop delivers exact paths, including non-Latin names, and hover shows

The test folder held `tést 音楽 file (1).wav`, `Ünïcödé — 日本語 mix.flac`, `привет мир.ogg`, `space & quote's [x].mp3`, `broken.wav` (`broken recording.wav` in the round-1 runs), `notes.txt` and the folder `a folder`. In Thunar I selected all 7 items and dragged them into the app with the pointer.

- **Wayland (primary): pass.** Thunar ran as a GTK Wayland client inside weston, the app as a GPUI Wayland client, and the transfer went over `wl_data_device` with `text/uri-list`.
  - The app logged `HOVER paths=7`, then `DROP count=7` with all 7 paths byte-exact and `exists=true`, then `DROP added=5 duplicates=0 rejected=2` (the folder and the `.txt`, per D-05).
  - Hover: the whole window gets a border and the drop zone tints (`wayland/01-hover-thunar-drag.png`, `02-dropped.png`).
  - Caveat: this was weston. GNOME and KDE Wayland are owner steps 5–6.
- **X11 (fallback): pass, and scripted.** [`scripts/linux-x11-drop-test.sh`](scripts/linux-x11-drop-test.sh) does a real Thunar → app XDND drag under Xvfb, driven by `xdotool`. **14/14 checks pass:**
  - hover, the 7 exact paths, and the 2 rejections;
  - the unfocused batch end, and that only `broken.wav` failed (`4 of 5 done, 1 failed`);
  - `NOTIFY via=gpui`, and the D-Bus `Notify` call.
  - Thunar, dunst and the app run with throwaway `XDG_CONFIG/CACHE/DATA_HOME` dirs, and everything is removed on exit.
- **macOS and Windows:** needs the owner. GPUI reads `NSFilenamesPboardType` on macOS (a deprecated pasteboard type that still works), and on Windows uses an OLE drop target with `CF_HDROP` and `DragQueryFileW` (UTF-16 paths).

### 2. Reveal selects the exact file; the notification and the close prompt work

- **Reveal on Wayland and X11: pass.**
  - The chain is GPUI `reveal_path` → portal `OpenURI.OpenDirectory` (with the file's fd) → the portal calls `FileManager1.ShowItems(["file:///tmp/loudnorm-wl/t%C3%A9st%20%E9%9F%B3%E6%A5%BD%20file%20(1).wav"])`, the exact file. Thunar opened the folder with that file selected (`04-reveal-selects-file.png`, `dbus.log`).
  - Without a working portal (no `OpenURI`), GPUI logs `Failed to open with dbus: …` and opens the folder **without** selecting the file.
- **Notification: pass on Linux (Wayland and X11).**
  - Round 2 uses **GPUI's built-in `cx.show_system_notification`**, after `cx.set_app_identity(id, name)` at startup. On Linux, GPUI sends it with notify-rust internally. The X11 script captured `Notify("Loudnorm GPUI Spike", "Batch finished", "4 of 5 done, 1 failed", actions=[default])` on D-Bus, after `NOTIFY via=gpui`.
  - **Fallback to `notify-rust`:** only where GPUI cannot deliver (macOS outside an `.app` bundle, where `UNUserNotificationCenter` aborts), or when forced with `SPIKE_NOTIFY=notify-rust`. Every send logs which path fired.
  - **Windows:** GPUI registers the AppUserModelID itself (`register_app_user_model_id`), so toasts no longer depend on the Start-menu shortcut.
  - **macOS:** `UNUserNotificationCenter`; it asks for permission the first time.
  - macOS and Windows delivery are owner steps.
- **Close prompt: pass on Wayland and X11.**
  - On Wayland, the app's own client-side title-bar close button, and on X11 Ctrl+Q, both lead to "Files are still processing". **Keep working** keeps the window; **Cancel files and close** exits.
  - With nothing pending, close exits at once.
  - On Linux, GPUI draws its own in-window prompt. macOS uses `NSAlert` and Windows `TaskDialogIndirect`.
- **macOS and Windows:** needs the owner. Reveal uses `NSWorkspace selectFile:inFileViewerRootedAtPath:` on macOS and `SHOpenFolderAndSelectItems` on Windows, and both select the file.

**Also verified on Linux:**
- **Click-to-browse (Wayland and X11):** the portal file picker, a GTK dialog with our "Add" label. It returned the selected paths exactly, including the non-Latin names: 4 on X11, 2 on Wayland.
- **Settings (Wayland):** Select (Podcast, Custom). NumberInput: typed `-18.5`, then `+` → −18.0, and the status line read "Target: −18 LUFS". Switch (notify off).
- **Theme (Wayland):** follows the system live through the portal `color-scheme` setting (`08-dark-theme.png`).
- **Client-side title bar (Wayland):** drags the window.

### 3. Launches without a GPU (stock VM / CI runner)

- **Linux:** GPUI's wgpu renderer picked **llvmpipe (GL/EGL), `is_software_emulated: true`**, both locally and on CI.
  - **X11 on Xvfb:** works, locally and on CI.
  - **Wayland:** works on any compositor that provides `wl_seat`. CI run 2 used weston 13 nested in Xvfb, run 3 again (`STARTUP backend=wayland (compositor has wl_seat)`, first frame 140 ms, `ENGINE ok`, exit 0); locally, weston 15 headless with `--fake-seat`.
  - **Wayland compositor without `wl_seat`:** GPUI itself panics (`Wayland compositor does not provide wl_seat`, `gpui-pre-linux` `platform.rs:381`; recorded in CI run 2).
- **No Vulkan and no EGL driver:** `open_window` fails with `Failed to create surface for any enabled backend`. The round-1 spike printed this, but its `cx.quit()` did not stop the Linux event loop, so **it hung**, as the reviewer saw.
- **Both failure modes are catchable. Round 2 adds a startup guard** ([`src/startup.rs`](src/startup.rs)):
  - **Before GPUI connects:** probe the Wayland compositor for `wl_seat`, `wl_compositor` and `xdg_wm_base`.
    - If it is unusable and `DISPLAY` is set, **fall back to X11** (`Application::with_windowing`), per D-21.
    - Otherwise exit **2** with the reason.
  - **Window cannot be opened:** exit **3** with a driver hint.
  - **Watchdog:** exit **4** if no frame is drawn within 30 s, for any other hang. This path is not exercised by a test.
  - [`scripts/linux-startup-guard-test.sh`](scripts/linux-startup-guard-test.sh) checks 5 scenarios locally and on CI run 3 (**5/5 PASS on `ubuntu-24.04` too**, see `evidence/ci/run3-startup-guard.txt`):
    - no display → 2
    - a missing Wayland socket → 2
    - no seat → 2
    - no seat with X11 available → X11 fallback, which runs
    - no Vulkan/EGL → 3, in under a second instead of a hang
- **macOS (CI):** the bundle launched from the `.dmg` copy and rendered through Metal. `gpu_specs()` returns `None` on macOS.
- **Windows (CI):** a Hyper-V VM whose only display adapter is "Microsoft Hyper-V Video". GPUI's D3D11 renderer picked "Microsoft Basic Render Driver", which is WARP, and rendered.

### 4. cargo-packager produces installable packages that bundle the sidecar

| Package | Sidecar location | Resolved at runtime (`ENGINE ok path=…`) |
|---|---|---|
| `.deb` | `/usr/lib/loudnorm-gpui-spike/ffmpeg` | **CI:** installed with `apt-get install ./…deb`, launched from `/usr/bin` → `/usr/lib/loudnorm-gpui-spike/ffmpeg`. Also run extracted, locally. |
| `.AppImage` | `$APPDIR/usr/lib/loudnorm-gpui-spike/ffmpeg` | **CI and locally:** extracted AppRun → `…/squashfs-root/usr/lib/loudnorm-gpui-spike/ffmpeg` |
| `.dmg` | `Loudnorm GPUI Spike.app/Contents/MacOS/ffmpeg` | **CI:** mounted, the `.app` copied out and launched → `…/Contents/MacOS/ffmpeg` |
| NSIS `.exe` | `%LOCALAPPDATA%\Loudnorm GPUI Spike\ffmpeg.exe` | **CI:** `setup.exe /S`, launched from the install dir. Run 1 printed `\\?\C:\…\ffmpeg.exe`. **Round 2 uses `dunce`, and run 3 checks there is no `\\?\` prefix** (run 3: `ENGINE ok path=C:\Users\runneradmin\AppData\Local\Loudnorm GPUI Spike\ffmpeg.exe`, no prefix). |

- **Linux `.deb` collision:** cargo-packager puts `binaries` and `external-binaries` in `/usr/bin`, where `ffmpeg` would clash with the distro package. The spike ships it as a resource under `/usr/lib/<app>/`. The same applies to Tauri's `externalBin`.
- **AppImage:** linuxdeploy's bundled `strip` fails on newer system libraries (`.relr.dyn`), so packaging needs `NO_STRIP=1`. The AppImage bundles `libxkbcommon(-x11)`, `libxcb-xkb`, `libXau` and `libXdmcp`. Vulkan, GL and Wayland come from the host (`dlopen`).
- **macOS signing:** cargo-packager with `signing-identity = "-"` **ad-hoc signs the bundle and the sidecar** (D-10). `codesign` reports `flags=0x10002(adhoc,runtime)` for both, and `--verify --deep --strict` reports "valid on disk". Not notarized.

### 5. Idle CPU and binary size

| Measure | Linux Wayland | Linux X11 | macOS (CI) | Windows (CI) |
|---|---|---|---|---|
| Idle CPU, empty window, 30 s | **0.03 %** (nested weston, local) | **0.4 %** local (Xvfb), **0.2 %** CI | not measured (owner: step 14) | not measured (owner: step 14) |
| CPU, Measuring row on screen, spinner (`SPIKE_REDUCED_MOTION=0`) → **reduced motion** (default without a GPU), 20 s | 65 %* → **0.0 %** (local, nested weston) | 18.3 %* → **0.3 %** (local, Xvfb) | owner | owner |
| CPU, 6-file batch running, smooth → **reduced motion**, 9 s | 61 %* → **15 %** | 17.4 %* → **5.7 %** | owner | owner |
| RSS, idle | 183 MB* | 160 MB* local; 176 MB* CI | — | — |
| Cold start: process start → first frame | 87–94 ms, 5 runs (local) | 85–87 ms, 5 runs (local); 105–127 ms, 5 runs (CI) | 208–238 ms, **3 runs** (the first launch on a fresh runner: 1507 ms) | 103–132 ms, **3 runs** (first launch: 1076 ms) |
| Wall time, process start → exit after first frame (includes teardown) | 124–131 ms | 119–123 ms local; 149–174 ms CI | 289–342 ms | 169–332 ms |
| App binary (release, stripped) | 44.05 MB (x86_64) | same | 20.06 MB (arm64) | 26.99 MB (x64) |
| App binary, size-optimized (fat LTO, `opt-level=s`, `panic=abort`) | 22.89 MB (local; 4 min 12 s build) | | | |
| Package | `.deb` 16.76 MB, `.AppImage` 16.35 MB (CI run 1; local 16.32 MB) | | `.dmg` 7.99 MB | NSIS 7.76 MB |
| Clean release build | 4 min 11 s (4 vCPU) | | 2 min 08 s | 14 min 44 s |

Run-1 numbers, except where noted. Run 3 ([link](https://github.com/danshtu/loudnorm/actions/runs/45721134408)) re-measured: Linux X11 idle 7 ticks per 30 s (0.23 %), RSS 175 MB, first frame 139–145 ms (5 runs; a fresh runner's first launch took 2111 ms). Linux Wayland first frame 140 ms. macOS first frame 195–211 ms (3 runs; first launch 910 ms). Windows first frame 136–190 ms (3 runs; first launch 453 ms). Sizes: Linux 44.08 MB binary, `.deb` 16.78 MB, AppImage 16.32 MB; macOS 20.07 MB binary, `.dmg` 8.00 MB (ad-hoc signed again); Windows 27.01 MB exe, installer 7.77 MB.

\* Measured with **software rendering**, which rasterizes on the CPU. An idle window does no work: the queue timer stops when nothing is pending, and GPUI draws only on change.
- Every animation frame is a full software redraw of the window. In round 1 the spinner alone cost 19 % of a core on Xvfb, and 65 % under nested weston, which also composites in software.
- **Since 2026-11-26 the app switches to reduced motion when it detects a software renderer** (see the next section), which brings this down to the bold numbers.
- On a real GPU nothing changes: spinner, smooth progress at 20 updates a second.

Context for size: the build plan expects a Tauri binary of about 5–10 MB, but a Tauri AppImage of 70 MB or more, because it bundles WebKitGTK. GPUI's binary is larger, but its Linux packages are smaller because there is no web engine to bundle.

## Reduced motion without a GPU (2026-11-26, after run 3)

The owner asked for a text indicator instead of the animated spinner when there is no GPU. Implemented in [`src/motion.rs`](src/motion.rs) and `shell.rs`:
- **Detection** happens at the first frame, from GPUI's renderer info. Reduced motion is on for llvmpipe, lavapipe, softpipe and SwiftShader, or anything GPUI flags as software emulated. It is also on for **Windows WARP** ("Microsoft Basic Render Driver", vendor `0x1414`), which GPUI does *not* flag as software, so the name is checked. `SPIKE_REDUCED_MOTION=1` or `0` overrides the detection.
- **Row text:**
  - Measuring: `1/2 · Measuring…` with no spinner, then an elapsed counter (`1/2 · Measuring… 3 s`, `1:05` after a minute), so a long file still visibly moves.
  - Normalizing: `2/2 · Normalizing 42%` with the progress bar.
  - The step labels are shown with a GPU too; the spinner stays there.
- **Redraws:** the queue timer runs every 500 ms instead of 50 ms, and the window redraws only when the visible text changed (a new percentage, a new elapsed second, a state change).
- **Footer:** "Reduced motion (no GPU)". **Log:** `UI reduced_motion=true (software renderer: …)`.
- **Verified locally on llvmpipe** (X11 on Xvfb, and Wayland on nested weston): see the §5 numbers, the screenshots, both regression scripts (guard 5/5, X11 drag 14/14), and 6/6 unit tests, including the WARP name.
- **Not in run 3's packages.** CI did not run after this change: Windows WARP detection is unit-tested only, and macOS and Windows need a new `spike.yml` run.

## Round-2 changes (reviewer requests)

- **Free-text field:** Settings → **Name suffix** (gpui-component `Input`). It logs `SETTING suffix="…" codepoints=[…]`, so the owner can paste exactly what a dead key or input method produced.
  - **X11 (agent): dead keys work.** `_`, `dead_diaeresis u`, `n`, `dead_diaeresis i` gave `codepoints=[U+005F U+00FC U+006E U+00EF]`, precomposed. Direct CJK keysyms gave `日本`.
  - **Wayland: not verifiable here.** Weston's X11 backend uses its own `us` keymap, so the harness cannot send dead keys. Owner step 13.
  - **Checked and ruled out:** GPUI's Wayland compose table comes from `LC_CTYPE`, falling back to `C`, and the `C` Compose file on disk is empty. libxkbcommon maps `C` to the `en_US.UTF-8` table, though: `xkbcli compile-compose --locale C` lists the same 132 `dead_diaeresis` sequences. So dead keys do not depend on `LC_CTYPE`, and no workaround is needed.
- **Scripted failures:** only names containing `broken` fail. Non-Latin names never fail.
- **Notifications:** GPUI's built-in path first, `notify-rust` as fallback (see §2).
- **Startup guard:** see §3.
- **Windows paths:** shown without the `\\?\` prefix (`dunce`).
- **Hygiene:** unit tests delete their temp dirs. The X11 script uses temp XDG homes, so `~/.config/Thunar`, dconf, recent files and caches are not touched.
  - Round 1's manual sessions had written `~/.config/Thunar`, `~/.config/xfce4`, `~/.config/dconf` (from the theme test), `~/.local/share/recently-used.xbel` and `~/.cache/mesa_shader_cache`. All were created on 2026-11-25 by those sessions, and they were removed.

## Crates

| Crate | Version | Notes |
|---|---|---|
| `gpui-kit` | `=0.11.0` | Longbridge's component library (formerly `gpui-component`) plus a facade over GPUI. Feature `gpui-fast` (a Longbridge fork) is **off**. |
| `gpui-pre` | `=0.3.14` (pinned by gpui-kit) | Snapshot of zed@f126950 (see Supply chain). |
| `gpui-pre-platform` | `=0.3.14` | Listed directly to enable `wayland`: gpui-kit forwards `x11` alone. |
| `wayland-client` | `=0.31.15` (Linux) | Already in the tree. Used by the startup guard's `wl_seat` probe. |
| `notify-rust` | `=4.19.0` | The fallback notification path. |
| `dunce` | `=1.0.5` | Paths without `\\?\` on Windows (CC0-1.0 OR MIT-0 OR Apache-2.0). |
| `log` | `0.4` | Already in the tree. Prints GPUI's own warnings (`LOG …`). |
| `cargo-packager` (tool) | `0.11.8` | No prebuilt binaries, so CI runs `cargo install` (cached). |

- **Dependency tree:** 813 packages in `Cargo.lock`; about 504 runtime crates on Linux, 399 on macOS and 385 on Windows.
- **`cargo deny`** with the repo's `deny.toml`: sources and advisories ok. The only licence that would need allowing is `enum-iterator`'s 0BSD (permissive). Nothing in the GPUI tree is GPL.

## System packages

- **To build (Arch):** `sudo pacman -S --needed base-devel libxcb libxkbcommon libxkbcommon-x11`. Only `libxkbcommon-x11` was missing on a stock `base-devel` box.
- **To build (Ubuntu 24.04)**, as in `spike.yml`: `pkg-config libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libfreetype-dev libfontconfig-dev`.
- **To run:**
  - `.deb` Depends: `libxcb1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libegl1 | libvulkan1`.
  - A Vulkan or GL/EGL driver; Mesa is enough.
  - For the file picker and Reveal-with-selection: `xdg-desktop-portal` with a backend.
- **Headless test setup (Arch):** `mesa vulkan-swrast vulkan-icd-loader xorg-server-xvfb weston xdotool imagemagick thunar dunst noto-fonts-cjk xdg-desktop-portal xdg-desktop-portal-gtk xdg-utils`.

## Known gaps and risks

- **Lineage and stability:** see Lineage.
  - The crates come from one third-party publisher.
  - Breaking minors land every 1–3 weeks.
  - The crates.io dependency set differs from what Zed tests (`wgpu 30.0.1` instead of a git revision).
  - The official `gpui` crate is 13 months behind.
- **GPUI panics without `wl_seat`, and hangs on renderer failure** (because `cx.quit()` has no effect at that point). Both are caught by the spike's guard, and the real app needs the same guard.
- **Wayland dead keys and input methods:** not verifiable in this harness. Needs the owner's check on GNOME and KDE (step 13).
- **Portal dependency on Linux:** Reveal-with-selection and the file picker need `xdg-desktop-portal` with `OpenURI` and `FileChooser`. GPUI reports failures only via `log`, so the real app needs a logger.
- **Client-side decorations:** on GNOME/weston the title bar is gpui-component's, not Adwaita's.
- **Software-rendering cost while animating:** reduced to 0–15 % of a core by reduced motion (see §5 and the Reduced-motion section). It is still higher on Wayland than on X11.
- **No cross-checking from one OS:** `cargo check --target` for Windows or macOS fails on Linux in GPUI's build scripts (`llvm-rc`, Metal). Every OS needs its own CI job.
- **Binary size:** 44 MB stripped (23 MB size-optimized), because the component library brings a lot.
- **Windows sidecar:** spawn with `CREATE_NO_WINDOW` (done). This applies under either UI choice.

## Not measured or not verified

- **Accessibility:** screen readers and keyboard-only navigation.
- **Input methods (CJK):** on every OS. Dead keys only on X11 (agent).
- **Multi-monitor, fractional scaling and HiDPI.**
- **Idle and animation CPU on macOS and Windows.**
- **macOS and Windows:** drop, Reveal, notification and close prompt.
- **Linux desktops:** GNOME and KDE, as opposed to weston. X11 under a real window manager.
- **The 30 s no-frame watchdog** (exit 4) is not exercised by any test.
- **Reduced motion on Windows and macOS:** no CI run since the change. WARP detection is unit-tested only.

## Still needs the owner (CHECKLIST.md)

- **macOS and Windows:** every interactive step, idle CPU, and install with the unsigned-app workaround.
- **Linux, GNOME/KDE Wayland:** drop from Files/Dolphin, Reveal, the notification, the CSD title bar, and dead keys or an input method in the suffix field.

## Evidence

- [`evidence/supply-chain.txt`](evidence/supply-chain.txt): the full supply-chain diff output.
- [`evidence/linux-local/wayland/`](evidence/linux-local/wayland/) and [`x11/`](evidence/linux-local/x11/): round-1 screenshots, app logs and D-Bus captures (drop, notification, Reveal, settings, browse, close prompt, theme).
- [`evidence/round2/`](evidence/round2/): round-2 local logs (X11 drag script, startup guard, suffix typing).
- [`evidence/ci/`](evidence/ci/): CI screenshots and key logs from runs 1, 2 and 3, copied from the artifacts, which expire after 14 days.
