# Decision log

Each choice not dictated by `00-agent-handoff.md`: the decision, the reason, and the phase. Maintained by the lead agent only; workers propose entries in their phase reports. Newest entries go at the bottom.

| # | Decision | Reason | Phase |
|---|---|---|---|
| D-01 | Rust for everything. UI defaults to Tauri 2 + Svelte 5/TS unless the GPUI spike (build plan §1a) passes; final choice is D-12. | See build plan §1. Core is UI-independent, so the UI choice can wait until Phase 5. | 0 |
| D-02 | FFmpeg `loudnorm` + `ffprobe` as sidecars, not linked | The engine is a separate process, so cancel = kill and app licensing is unaffected. | 0 |
| D-03 | Build a minimal LGPL FFmpeg ourselves from a pinned tarball | Covers pinning, LGPL compliance, and size together. Trusted LGPL macOS builds are not reliably available from third parties. | 0 |
| D-04 | Core crate has no Tauri dependency; the engine sits behind a trait | Decision 3. Error paths are testable with a fake engine. | 0 |
| D-05 | Drop-time check = "is a file" + extension allowlist. Content validity is checked in the pipeline. | Keeps drop instant with 40 files. A corrupt file then fails as a row, as §7 requires, instead of being silently rejected. | 0 |
| D-06 | "Force a lossless format" = FLAC | Universally supported, compressed, keeps metadata. | 0 |
| D-07 | Output written to a temp file in the destination dir, then renamed. Crash journal plus launch sweep. | Atomic results and the force-quit acceptance check on macOS, which lacks PDEATHSIG and Job Objects. | 0 |
| D-08 | "Measures at the target" tolerance = ±0.5 LU integrated, true peak ≤ ceiling + 0.1 dB | The gate needs a number. loudnorm in linear mode is typically within 0.1–0.3 LU. | 0 |
| D-09 | Map only the first audio stream (`-map 0:a:0`), metadata copied, embedded cover art **dropped** in v1 | Smaller and safer. **Confirmed by the owner, 2026-11-25.** | 0 |
| D-10 | Prototype builds are unsigned. On macOS they are ad-hoc signed only, so testers must right-click → Open or run `xattr -dr com.apple.quarantine`. Windows shows SmartScreen. | The owner deferred paid accounts. The Phase 7 "clean machine" gate is run with these documented workarounds until signing is added. | 0 |
| D-11 | Display name `Loudnorm`, binary `loudnorm`, bundle identifier `io.github.danshtu.loudnorm` | The owner chose the name. The identifier is taken from the repo's previous module path and is easy to change before the first public release. It also sets the config and log directory names. | 0 |
| D-12 | *(reserved: UI framework, decided by the GPUI spike, track SP)* | | 1 |
| D-13 | Rust toolchain pinned to `1.100.0` in `rust-toolchain.toml`; CI reads the same file | One toolchain everywhere; reproducible builds. | S |
| D-14 | Our crates carry the placeholder licence `LicenseRef-Loudnorm-Proprietary`, exempted per crate in `deny.toml`. Private (`publish = false`) third-party crates are **not** exempt. Git dependencies are denied unless the lead adds them to `[sources].allow-git`. | The reviewer proved the previous `[licenses.private] ignore` let a GPL git dependency through, and Zed's crates are GPL with `publish = false`. **The owner chooses the real licence later.** | S |
| D-15 | CI: Linux runs fmt, clippy, tests and deny on every push. On PRs to `dev`/`master`, macOS and Windows run tests only, and only after Linux passes. nextest pinned to 0.9.152. | Keeps paid macOS (10×) and Windows (2×) minutes for real cross-OS checks. | S |
| D-16 | `Settings::sanitized()` is the single set of validation rules, used by `load()` and required before `save()`. The UI's `update_settings` must call it. | One place for the rules; the reviewer showed a direct deserialize bypassed them. | 1 |
| D-17 | Clamp ranges: custom target −70…−5 LUFS, true peak −9…0 dBTP, LRA 1…50 | Confirmed identical to FFmpeg 9.1's `loudnorm` option limits (`ffmpeg -h filter=loudnorm`). | 1 |
| D-18 | Settings files are never lost silently: a corrupt or over-1 MiB file is backed up as `settings.corrupt-<secs>[-n].json` (newest 5 kept); a newer-version file is copied to `settings.v<N>-backup.json` before it can be overwritten. Load warnings carry the underlying error for the log. | Handoff decision 8 (safe to lose, never fail to launch) plus decision 10 (log failure detail). | 1 |
| D-19 | Suffix rules: invalid if empty, whitespace-only, `.`/`..`, ends in `.` or space, contains path/reserved characters, control or bidi characters, or exceeds 64 characters → reverts to `_normalized`. A folder path with NUL or not valid UTF-8 → "next to original". Unknown keys (top-level or nested) are ignored. | The pipeline builds file names from these; forward compatibility. | 1 |
| D-20 | Accepted: a number too large for f64 anywhere in the file makes the whole file `Corrupt` (backed up, defaults used). Symlinked `settings.json` is replaced by a regular file; file mode 0600 on Unix. | Safe outcomes; not worth extra code. | 1 |
| D-21 | Linux display: **Wayland is the primary target, X11 the fallback.** One binary with both backends; it uses Wayland when `WAYLAND_DISPLAY` is set, otherwise X11. Wayland failures block a phase gate; X11 failures are fixed but judged as fallback. | Owner decision, 2026-11-25. Matches GPUI's own backend selection (checked in gpui-pre-linux 0.3.14 `display_connection.rs`). | SP |
