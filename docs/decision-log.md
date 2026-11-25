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
