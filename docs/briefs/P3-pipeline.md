# Brief P3: Per-file pipeline

**Profile:** Opus 5.5 · **Branch:** `phase-3-pipeline` · **Starts after:** P2 is merged · **Blocks:** P4

## Goal

Take one dropped file plus the settings snapshot taken when it was dropped, and turn it into a correctly normalized output file, or into exactly one plain-language failure. There is no queue or parallelism yet (that's P4) and no UI.

Read:
- `docs/briefs/README.md` (rules)
- handoff §2, §4.2 (settings, including "no lower quality"), **§4.4 (errors: every row must be reachable by a test)**, §5 decisions 5, 7, 8 and 9, and §7
- build plan §3 and §4
- `docs/decision-log.md`, especially:
  - D-05: drop check
  - D-06: lossless means FLAC
  - D-07: temp file then rename, plus the crash journal
  - D-08: tolerances
  - D-09: first audio stream only, cover art dropped
  - D-16 and D-19: `Settings::sanitized`
  - D-25: PCM layouts
  - D-27 and D-28: linear gain only, `plan_gain`

## Deliver (only these paths)

- `crates/loudnorm-core/src/pipeline.rs` (it may be split into `pipeline/` submodules), `errors.rs` and `journal.rs`
- `crates/loudnorm-core/src/engine/`: **additions only**. Add an optional spawn observer on `FfmpegEngine`, for example `FfmpegEngine::with_spawn_observer(Arc<dyn SpawnObserver>)`, which receives `(pid, exe, kind)` when a child starts and again when it ends. The journal needs PIDs, and the `Engine` trait must not change.
- `crates/loudnorm-core/Cargo.toml`. Allowed new dependencies: `fs4` (free disk space). `sysinfo` may become a normal dependency, for the journal sweep.
- Tests under `crates/loudnorm-core/tests/pipeline*.rs`, plus a **fake engine** for injecting failures (test-only, implementing the `Engine` trait).

## Requirements

1. **API.**
   - `pub async fn run(job: FileJob, engine: Arc<dyn Engine>, ctx: &PipelineCtx, cancel: CancellationToken, events: impl FnMut(FileEvent)) -> FileOutcome`
   - `FileJob { id, input: PathBuf, settings: Arc<Settings> }`. The settings are a snapshot taken at drop time (decision 9).
   - `PipelineCtx` holds the output-name reservations (see 4) and the journal.
   - `FileEvent`: `Checking`, `Measuring`, `Normalizing(f32)`, `Verifying` (lossy outputs only, D-32).
   - `FileOutcome`: `Done { before_lufs, after_lufs, after_tp, limited_by_peak, output }`, `Failed(Failure)`, `Cancelled`, `Skipped { reason }`, or `EngineBroken(detail)` (the engine is missing or the wrong version, which the app escalates).
   - Also export `pub fn is_supported_input(path) -> bool`, used by P4's drop check (D-05).
     - **Accepted extensions:** wav, wave, aif, aiff, aifc, flac, mp3, m4a, aac, ogg, oga, opus, wma.
     - **Matching:** case-insensitive.
     - **Rejected:** directories.
2. **Preflight (decision 7), before any expensive work:**
   - The input exists → otherwise **Missing**.
   - It opens for reading → otherwise **Unreadable**.
   - The output directory is writable, checked by creating and then deleting a probe file → otherwise **OutputNotWritable**.
   - There is enough free space (`fs4`) for the estimated output plus a 10% margin plus 10 MB → otherwise **DiskFull**. Estimate the size from the probe's duration and the chosen output bitrate, or for PCM from rate × channels × bytes per sample, and for FLAC from about 0.7 × the PCM size. In overwrite-original mode the temp file needs the full size as well.
   - Then **probe**. No audio stream means **Unreadable**.
3. **Measure, then plan, then normalize.**
   - Measure with `Engine::measure`, then `plan_gain` (D-27/D-28), then `Engine::normalize`.
   - `before_lufs = input_i`. `after_*` come from the plan.
   - Report `limited_by_peak` so the UI can explain why a file ended up quieter than the target.
4. **Output naming (§4.2):**
   - **Location:** next to the original, or the fixed folder. Re-validate with `Settings::sanitized` and never trust raw values.
   - **Suffix:** `<stem><suffix>.<ext>`. The extension changes when the format changes, for example to `.flac` for lossless.
   - **Overwrite original:** the output path is the input path. The original is replaced **atomically** and is never truncated mid-way.
   - **Conflict policy:**
     - *Rename with counter:* `<stem><suffix> (2).<ext>`, `(3)`, …
     - *Overwrite:* replace the existing file.
     - *Skip:* `Skipped`.
   - **Reservations in `PipelineCtx`:** two concurrent jobs must never pick the same output name, for example `a.wav` and `a.mp3` both becoming `a_normalized.flac`. Compare names case-insensitively on Windows and macOS. Re-check at finalize time, in case another program created the file meanwhile.
5. **Encoding: "no lower quality than the original" (§4.2).** This is a pure function from probe and settings to `(codec_args, container_args, ext)`, unit-tested on its own.
   - **Lossless inputs** (pcm_* in WAV or AIFF, FLAC, ALAC) keep the **same codec, sample format and bit depth** (D-25).
   - **Lossy inputs** use the same codec at a bitrate **no lower than the source's**, rounded up to the encoder's next standard step:
     - mp3 → `libmp3lame` CBR, steps 32…320k
     - aac → `aac`
     - vorbis → `libvorbis`
     - opus → `libopus`
     - wma → `wmav2`

     When the source bitrate is unknown, use a high default (mp3 320k, aac 256k, vorbis 256k, opus 192k, wma 192k).
   - **Forced lossless (D-06)** means FLAC at the source bit depth. Float or lossy sources become 24-bit FLAC.
   - **Container:** always pass an explicit `-f`: wav, aiff, flac, ipod (for m4a), adts, ogg, opus, asf or mp3.
   - **Lossy verify-and-correct (D-32, owner decision):** after encoding a lossy output, measure the encoded temp file with `Engine::measure`. If integrated loudness is more than 0.3 LU from the plan, or the true peak is over the ceiling, correct the gain once (`gain += plan_i − measured_i`, still capped so `measured_tp + delta ≤ ceiling − 0.1`) and re-encode to the same temp file. **Correct at most once.** Report the **measured** after values for lossy outputs; lossless outputs keep the computed values (they are exact). Emit a `Verifying` event during the check so the UI can show it.
   - **Speed benchmark (the owner's priority):** add `cargo xtask bench-pipeline` (or an `#[ignore]`d test) that times a 1-hour 128 kbps speech-like MP3 and a 1-hour 256 kbps AAC through the full pipeline, with and without verify-and-correct, using the default worker settings. Report wall times and the overhead percentage in your report. If the median overhead is above about 50%, flag it; the lead will take it to the owner.
   - **Stale gain tags (D-33):** don't copy `REPLAYGAIN_*` or `R128_*_GAIN` tags to the output (for example with `-metadata KEY=` for each such key found by probe, or an equivalent filter). Keep all other metadata.
6. **Partial files and cleanup (decision 5, D-07):**
   - Write to `.<stem>.loudnorm-<jobid>.partial.<ext>` in the **destination directory**.
   - An RAII guard deletes it on **every** non-success path: error, cancel, a dropped future, or a panic.
   - Atomic rename on success.
   - Because P2 guarantees the child is dead when `Cancelled` returns, deleting afterwards is safe on Windows too. Test it there.
7. **Crash journal (D-07):**
   - `journal.json` lives in an app-data path that is **injected**, not global.
   - Record each temp path before normalize starts, and each engine PID through the spawn observer. Remove entries when the job ends.
   - Write atomically, like settings.
   - `journal::sweep(path, bundled_ffmpeg)` runs at launch. It kills listed PIDs that are still alive **and** whose executable is the bundled ffmpeg (`sysinfo`), deletes listed temp files, then clears the journal.
   - **Never glob or delete files that aren't in the journal.**
8. **Error mapping (§4.4).** `Failure { kind, message, detail }`, where `detail` is the raw engine stderr or the io error. `kind` also gives the offered action:

   | Kind | Message | Action | Typical source |
   |---|---|---|---|
   | Missing | "File was moved or deleted" | Retry | input NotFound at preflight or mid-run |
   | Unreadable | "Can't read this file" | Retry | permission denied, empty or corrupt file, no audio stream, probe/measure `Failed` on invalid data |
   | OutputNotWritable | "Can't write to output folder" | Open settings | write probe or rename fails with permission denied or read-only |
   | DiskFull | "Not enough disk space" | Retry | preflight estimate, `StorageFull`/ENOSPC, stderr "No space left on device" or "not enough space on the disk" |
   | Other | "Processing failed" | Retry + details | everything else, including `Silent` and `TooShort` (the detail explains, e.g. "The file is silent") |

   `EngineBroken` (spawn NotFound for the engine binary, or `VersionMismatch`) is not a row failure. It goes up to the app (§4.4 "engine missing or broken").

## Gate (run all of these yourself)

```
cargo xtask fetch-engine
CI=true cargo nextest run --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses advisories bans sources
```

The tests must include:
- **Output at the target:** for every supported input format, the default settings produce an output that **re-measures** within ±0.5 LU of −14 LUFS, with true peak ≤ −1.0 + 0.1 dBTP. The output is next to the original, the original is byte-for-byte untouched, and the extension and container match.
- **Quality:** lossy outputs have a bitrate ≥ the source's (ffprobe). Lossless outputs keep the codec, sample format and bit depth. Forced lossless writes FLAC.
- **Lossy verify-and-correct (D-32):** with the P2 reviewer's worst cases (speech to MP3 128k and 320k, speech to AAC 256k and Opus 128k, pink noise to WMA 128k), the final lossy output re-measures within ±0.5 LU of the plan and its true peak is ≤ ceiling + 0.1 dB. Test that at most one correction happens, and that the shown after values are the measured ones.
- **Stale tags:** an input carrying `REPLAYGAIN_TRACK_GAIN` and `R128_TRACK_GAIN` produces an output without them, while other tags (title, artist) survive.
- **`limited_by_peak`:** a quiet, peaky input is reported as limited, and the output re-measures at its plan.
- **Every §4.4 row** is reachable: Missing (the file is deleted after it was queued), Unreadable (chmod 000 on Unix; 0-byte and truncated files on all OSes), OutputNotWritable (read-only folder), DiskFull (fake engine plus an injected `StorageFull`, and the preflight estimate tested with a fake free-space value), Other (fake engine), and EngineBroken (missing binary). Each one carries the right message, action and detail.
- **Cancel** during measure and during normalize leaves **no** `*.partial.*` file in the destination, on all three OSes.
- **Journal:** start a normalize from a re-executed test binary acting as the "app", `SIGKILL` it, then run `sweep`. There is no leftover temp file and no orphan ffmpeg. On macOS (no PDEATHSIG), the sweep itself must kill the orphan. Unrelated files are never touched.
- **Naming:** suffix, overwrite-original (atomic, and the original survives a cancel), the counter, skip, the extension change under lossless, the concurrent-reservation clash, the fixed folder, and names with spaces, CJK, emoji, punctuation and (on Linux) non-UTF-8 bytes.
- **Decision 9:** the snapshot is honoured. Changing the settings after the job is created doesn't affect it.

CI is green on all three OSes.
