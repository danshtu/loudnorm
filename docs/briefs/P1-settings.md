# Brief P1: Settings

**Profile:** Sonnet 5.5 · **Branch:** `phase-1-settings` · **Starts after:** S is merged · **Runs alongside:** E, SP

## Goal

Load, save, defaults, and validation for the app's settings, with no UI. Handoff §4.2 (settings table) and §5 decision 8 ("settings are safe to lose") are the spec.

Read: `docs/briefs/README.md` (rules), handoff §4.2, §5.8, §5.9, build plan §3 (the `Settings` / `SettingsStore` shapes are **frozen**) and §5 Phase 1.

## Deliver (only these paths)

- `crates/loudnorm-core/src/settings.rs`, plus a `pub mod settings;` line in `lib.rs`
- `crates/loudnorm-core/Cargo.toml`: add only `serde` (derive), `serde_json`, `directories`, `tempfile`, `thiserror`
- Tests in `settings.rs` (`#[cfg(test)]`) and/or `crates/loudnorm-core/tests/settings.rs`

## Requirements

1. **Defaults must match handoff §4.2 exactly:**
   - Streaming −14 LUFS, true peak −1.0 dBTP, LRA 11
   - next to original, suffix `_normalized`, rename with a counter
   - same as input format, start on drop on, notify on
   - `defaults_note_dismissed = false`

   Add one test that asserts every default, field by field.
2. **Location:** `directories::ProjectDirs::from("io.github", "danshtu", "loudnorm")` config dir, file `settings.json` (D-11). Add `SettingsStore::at(path)` for tests. It is an addition to the frozen shape, so it is allowed.
3. **Format:** pretty JSON with snake_case keys and a top-level `"version": 1`. Document the schema in the module doc comment. `Target` serialises readably, for example `{"preset":"podcast"}` or `{"preset":"custom","lufs":-18.0}`. Add `Target::lufs() -> f64`.
4. **`load()` never fails and never panics.** It returns `LoadOutcome { settings, warnings: Vec<LoadWarning> }`.
   - **Missing file:** defaults, no warning.
   - **Not valid JSON:** rename the file to `settings.corrupt-<unix-seconds>.json` (best effort), use defaults, warn `Corrupt`.
   - **Unreadable** (permissions or IO error): defaults, warn `Unreadable`.
   - **Per-field fallback:** parse into `serde_json::Value` first, then take each field on its own. A missing **or wrong-typed** field falls back to its default alone, and all other fields survive. Unknown extra keys are ignored.
   - **Out of range:** clamp numerics and warn `ValuesCorrected(field names)`. Ranges: custom target −70…−5 LUFS, true peak −9…0 dBTP, LRA 1…50. A non-finite value (NaN or ∞) falls back to the default.
   - **Invalid suffix:** an empty suffix, or one containing `/ \ : * ? " < > |` or control characters, reverts to `_normalized`.
   - **Fixed folder:** a `Folder` path that is empty or relative reverts to `NextToOriginal`. A nonexistent absolute folder is **kept**; the pipeline reports it later.
   - **Newer version:** `version` > 1 still loads with per-field fallback and warns `NewerVersion(v)`.
5. **`save()` is atomic.** Create the dir if needed, write a `NamedTempFile` in the **same directory**, `sync_all`, then `persist` over `settings.json`. A crash mid-save leaves the old file or the new file, never a torn one, and no temp files are left behind on success. Save errors return `Err`; the caller decides what to show.
6. No global state. `Settings` is `Clone + PartialEq + Debug + Serialize + Deserialize`.

## Gate (run all of these yourself)

```
cargo nextest run -p loudnorm-core
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses advisories bans
```

Tests must cover at least:
- round trip of a fully non-default `Settings`
- missing file
- corrupt file: defaults, plus the backup file exists
- each numeric out of range (clamped)
- NaN
- one wrong-typed field while the others survive
- unknown extra key
- newer version
- read-only config dir: load still returns defaults, and save returns `Err`. Use `#[cfg(unix)]` with chmod; on Windows, skip with a comment.
- no leftover temp files after 100 consecutive saves
- the defaults test

CI is green on all three OSes for the draft PR.
