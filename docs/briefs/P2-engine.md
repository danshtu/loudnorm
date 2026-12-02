# Brief P2: Engine integration

**Profile:** Opus 5.5 · **Branch:** `phase-2-engine` · **Starts after:** E is merged (it needs the pinned binaries) · **Blocks:** P3

## Goal

Run the pinned FFmpeg from Rust, read its measurements, report progress, and cancel it promptly. There is still no pipeline logic: no output naming, no preflight, no error-message mapping (those belong to P3).

Read: `docs/briefs/README.md` (rules), handoff §5 decisions 1, 2, 4, 5, build plan §3 (the `Engine` trait and `FfmpegEngine` are **frozen**; additions are allowed) and §4 (engine details), and `docs/decision-log.md`.

## Deliver (only these paths)

- `crates/loudnorm-core/src/engine/`: `mod.rs` (trait + types), `ffmpeg.rs` (`FfmpegEngine`), `probe.rs`, `loudnorm_json.rs`, `progress.rs`, `process.rs` (spawning, kill-on-parent-death)
- `crates/loudnorm-core/Cargo.toml`. Allowed dependencies:
  - `tokio` (process, rt-multi-thread, sync, time, io-util, macros)
  - `tokio-util` (for `CancellationToken`)
  - `async-trait`
  - `libc` (unix only)
  - `windows-sys` (windows only)
  - dev-only: `sysinfo` and `tempfile`
- `crates/loudnorm-core/tests/engine*.rs` and shared test helpers
- `xtask`: implement `gen-fixtures`
- `xtask/src/main.rs` (fetch only): retry each `gh release download` up to 3 times with backoff. The lead saw one transient `gh release download failed` locally, and CI will call fetch on every job.
- `.github/workflows/ci.yml`: add `cargo xtask fetch-engine` (with `GH_TOKEN: ${{ github.token }}`) before the tests on **all** OS jobs, so engine tests run against the pinned build everywhere

## Requirements

1. **Types** (public, documented):
   - **`Probe`:** codec name, sample rate, channels, sample format / bits per sample, `bit_rate: Option<u64>`, `duration: Option<f64>`, container format name, `has_audio`. Parsed from `ffprobe -v error -print_format json -show_format -show_streams`, using the **first audio stream**.
   - **`LoudnormParams`:** `{ i, tp, lra }`.
   - **`Measurement`:** `input_i`, `input_tp`, `input_lra`, `input_thresh`, `target_offset`, plus `output_i`, `output_tp`, `normalization_type` when known.
   - **`NormalizeJob`:** `{ input, output, params, measured: Measurement, sample_rate: u32, codec_args: Vec<OsString>, container_args: Vec<OsString> }`. P3 decides which codec and container args to pass; P2 just passes them through.
   - **`EngineError`:** `Spawn(io)`, `Cancelled`, `Failed { code: Option<i32>, stderr_tail: String }`, `Parse { what, stderr_tail }`, `Silent` (when loudnorm reports `-inf` input loudness), `VersionMismatch { expected, found }`. `stderr_tail` holds the last 64 KiB at most. P3 maps these to user messages.
2. **Commands** follow build plan §4 exactly:
   - **Measure:** `-hide_banner -nostdin -i <in> -map 0:a:0 -af loudnorm=...:print_format=json -f null -`. Parse the **last** JSON object in stderr. The values are JSON strings, and `"-inf"` must be handled.
   - **Normalize:** the second-pass `loudnorm` with `measured_*`, `offset`, `linear=true`, `print_format=json`, plus `-ar <sample_rate>`, `-progress pipe:1 -nostats`, `-map 0:a:0`, `-map_metadata 0`, the codec and container args, `-y <output>`. Return the second-pass JSON (`output_i` is the "after" number).
   - Pass every argument as an `OsStr` through `Command`; never use a shell. Format numbers in a locale-independent way.
3. **Progress:** parse `out_time_us` (and `out_time_ms`, which FFmpeg actually reports in µs) against `Probe.duration`. Send 0–100 through the `mpsc::Sender<f32>`, keep it **monotonic**, cap it at about 10 updates/s, and send 100 on `progress=end`. If duration is unknown, send nothing; the UI shows an indeterminate state.
4. **Cancellation (decision 5):** when the `CancellationToken` fires, kill the child, **await its exit**, and return `Cancelled`. The process must be gone within 1 s. Also set `kill_on_drop(true)`. P2 doesn't delete partial files (that's P3), but the child must be dead before control returns.
5. **Kill on app death:**
   - **Linux:** `PR_SET_PDEATHSIG(SIGKILL)` in `pre_exec`, then check `getppid()` against the original parent to close the race. **Gotcha:** PDEATHSIG fires when the *spawning thread* exits, so all engine children are spawned from **one dedicated, long-lived spawner thread**. One approach: the thread holds a tokio `Handle`, calls `handle.enter()`, and spawns with `tokio::process::Command`; the `Child` comes back to the caller over a oneshot channel. Verify that this works with tokio's child reaping.
   - **Windows:** a process-wide Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Assign every child to it right after spawning.
   - **macOS:** no OS mechanism. Document the gap; the crash journal arrives in P3/P6.
   - Every `unsafe` block follows the rule in the briefs README.
6. **`self_check()`:** runs `ffmpeg -version` and `ffprobe -version`, and compares them with `pub const PINNED_FFMPEG_VERSION`. Add a test asserting that this constant equals `version` in `engine/engine.lock.toml`, read by the test, so the two can't drift apart.
7. **Locating the engine for tests:** a helper reads `LOUDNORM_FFMPEG` / `LOUDNORM_FFPROBE`, otherwise `engine/bin/<host-triple>/`. **Engine tests must fail, not skip, when the engine is missing in CI** (`CI=true`). Locally, print a clear "run `cargo xtask fetch-engine`" message.
8. **`cargo xtask gen-fixtures`:** generates, with the pinned ffmpeg, into `fixtures/generated/`:
   - the **EBU Tech 3341 reference tones**: stereo 48 kHz 1 kHz sine at −23 dBFS per channel (expected −23.0 LUFS) and at −33 dBFS (expected −33.0 LUFS), 20 s each
   - a short pink-noise WAV, FLAC, MP3, M4A (AAC), OGG (Vorbis), OPUS and WMA
   - silence
   - a 0-byte file and a truncated file

   Tests may instead generate what they need into a temp dir using the same helper. Both paths must share one implementation.

## Gate (run all of these yourself)

```
cargo xtask fetch-engine
cargo nextest run --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses advisories bans sources
```

The tests must include:
- **Reference tones:** both EBU tones measure within **±0.1 LU** of −23.0 and −33.0. This is the handoff's "generated test tone is measured correctly".
- **Second pass:** normalizing pink noise to −14 / −1 / 11 yields `output_i` within ±0.5 LU, true peak at most −1.0 + 0.1 (D-08), and a re-measure of the output file agrees.
- **Cancel:** cancel a normalize of a long input (≥ 10 min, generated) after progress has started. `Cancelled` is returned, and the ffmpeg PID no longer exists within 1 s (checked with `sysinfo`).
- **Progress:** monotonic, ends at 100, no more than about 10 updates per second.
- **Parsing:** silence returns `Silent`; a corrupt file returns `Failed` with stderr; a missing binary returns `Spawn`; a wrong version returns `VersionMismatch`.
- **Linux:** a child process running the engine is `SIGKILL`ed, and the ffmpeg it spawned dies, using a re-exec of the test binary as the "app".
- **Windows:** the same check, using the Job Object.
- **Paths:** a file name with spaces, CJK, emoji, quotes and `;` measures correctly on all three OSes.

CI is green on all three OSes, with the engine fetched in each job.
