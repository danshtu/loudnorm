# Rust Build Plan: Loudness Normalizer

This plan turns `00-agent-handoff.md` (the spec) into a Rust build. It is the **Phase 0 deliverable**: it picks the stack, fixes the project layout and core interfaces, and spells out each phase in Rust terms.

**The spec wins.** If this plan and `00-agent-handoff.md` disagree, follow the handoff and fix this plan. Nothing here changes a default from §4.2 or a decision from §5 of the handoff.

---

## 1. The stack (Phase 0, final with D-12)

| Layer | Choice | Version policy |
|---|---|---|
| Language | Rust, stable channel, edition 2024 | Pinned in `rust-toolchain.toml` (D-13) |
| UI | **GPUI** via the crates.io snapshot **`gpui-pre =0.3.14`** (Zed `f126950`) and **`gpui-kit =0.11.0`** (Longbridge component library). No webview. | Exact `=` pins, so bumps are deliberate (D-12) |
| Async runtime | `tokio` (process, sync, rt-multi-thread) | Lockfile |
| Audio engine | **FFmpeg** 9.1 (`loudnorm` measurement, linear-gain apply) plus `ffprobe`. A **custom minimal LGPL build** shipped next to the app binary as separate executables. | Pinned in `engine/engine.lock.toml` with a SHA-256 per target (D-22) |
| Packaging | `cargo-packager`: `.dmg` on macOS, NSIS `.exe` on Windows, `.deb` and `.AppImage` on Linux. Sidecars go in `Contents/MacOS/`, next to the `.exe`, and in `/usr/lib/loudnorm/` respectively. | Pinned in CI |
| Notifications | GPUI's built-in `show_system_notification`. `notify-rust` is a fallback only if a platform needs it. | — |

### Gate check (handoff Phase 0)

| Gate requirement | How the stack meets it |
|---|---|
| One stack for all three platforms | GPUI renders with Metal (macOS), DirectX 11 (Windows; WARP without a GPU) and wgpu (Linux, Wayland first, X11 fallback, D-21). Proven by the spike and by Zed 1.0. |
| File drag-and-drop | OS file drops deliver exact paths through `on_drop`, with a hover state. The spike verified real drags with non-Latin names on macOS (owner), Wayland and X11 (agents). |
| Small, self-contained app | No webview or runtime to install. The binary is about 20–27 MB (macOS and Windows) and 23–44 MB (Linux, size-optimized or not), the installer about 8 MB, plus about 8 MB of engine. Idle CPU is near 0% and RAM about 70 MB. |
| Decision 1 (bundled, pinned engine; licence fits) | As built in track E: LGPL-only FFmpeg, run as a separate executable and never linked (D-02, D-03, D-26). |

### 1a. UI spike result (D-12)

The throwaway spike (`spikes/gpui-shell`, PR #5, never merged) tested the five §1a criteria. Its evidence is on branch `track-sp-gpui-spike`: `RESULTS.md`, `owner-results/macos.md` and `evidence/`.
- **macOS:** the owner ran it by hand and every check passed.
- **Linux Wayland and X11:** agents verified real cross-client drags, reveal, notifications, the prompt and settings, and an independent reviewer reproduced them.
- **Windows:** CI only. The app launches on WARP, the installer works and the sidecar is found.

The owner waived the remaining manual columns (Windows, plus Linux by hand). Interactive Windows behaviour is therefore first checked by hand at the Phase 5 gate. Tauri 2 + Svelte remains the documented fallback if Phase 5 finds a GPUI defect that can't be worked around.

---

## 2. Repository layout

```
loudnorm/
├── Cargo.toml                  # workspace: crates/*, app, xtask
├── rust-toolchain.toml
├── crates/
│   └── loudnorm-core/          # NO UI dependency. Phases 1–4 live here.
│       ├── src/
│       │   ├── lib.rs
│       │   ├── settings.rs     # Phase 1
│       │   ├── engine/         # Phase 2: probe, measure, normalize, process control
│       │   ├── pipeline.rs     # Phase 3: per-file checks, passes, naming, cleanup
│       │   ├── errors.rs       # Phase 3: FailureKind + stderr classifier
│       │   ├── queue.rs        # Phase 4: worker pool, events, dedupe, cancel
│       │   ├── journal.rs      # crash recovery (partial files, orphan engine processes)
│       │   └── log.rs          # Phase 6: size-capped log
│       └── tests/              # integration tests; real ffmpeg via LOUDNORM_FFMPEG
├── app/                        # GPUI binary crate `loudnorm` (Phase 5): views, view-model, launch sequence
│   ├── src/
│   └── packaging/              # cargo-packager config; sidecars copied from engine/bin/<triple>/
├── engine/
│   ├── engine.lock.toml        # pinned FFmpeg version, artifact URLs, SHA-256 per triple
│   ├── build-ffmpeg.sh         # minimal LGPL configure flags (one script, all platforms)
│   └── LICENSES/               # LGPL text, lame/opus/vorbis notices, source offer
├── xtask/                      # `cargo xtask fetch-engine`, `verify-engine`, `gen-fixtures`
├── docs/
└── .github/workflows/          # ci.yml, engine.yml, release.yml
```

Targets: `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`. `aarch64-pc-windows-msvc` and `aarch64-unknown-linux-gnu` are stretch targets.

---

## 3. Core interfaces (`loudnorm-core`)

Workers must not change these signatures without approval from the lead agent. The shapes below are contracts, not finished code.

```rust
// settings.rs
pub struct Settings {
    pub version: u32,                 // schema version, currently 1
    pub target: Target,               // Streaming | Podcast | Broadcast | Custom(f64)
    pub true_peak_dbtp: f64,          // default -1.0
    pub loudness_range: f64,          // default 11.0
    pub save_location: SaveLocation,  // NextToOriginal | Folder(PathBuf)
    pub naming: Naming,               // Suffix(String = "_normalized") | OverwriteOriginal
    pub on_conflict: Conflict,        // RenameWithCounter | Overwrite | Skip
    pub output_format: OutputFormat,  // SameAsInput | Lossless   (Lossless = FLAC, see D-06)
    pub start_on_drop: bool,          // true
    pub notify_on_complete: bool,     // true
    pub defaults_note_dismissed: bool,
}
pub struct SettingsStore { /* path */ }
impl SettingsStore {
    pub fn at_default_location() -> Self;
    pub fn load(&self) -> LoadOutcome;            // never errors: Settings + optional warning
    pub fn save(&self, s: &Settings) -> io::Result<()>;   // atomic
}

// engine/mod.rs: a trait so pipeline/queue tests can use a fake engine
#[async_trait]
pub trait Engine: Send + Sync {
    async fn probe(&self, input: &Path) -> Result<Probe, EngineError>;
    async fn measure(&self, input: &Path, p: &LoudnormParams, cancel: &CancellationToken)
        -> Result<Measurement, EngineError>;
    async fn normalize(&self, job: &NormalizeJob, progress: &mpsc::Sender<f32>,
        cancel: &CancellationToken) -> Result<Measurement /* output loudness */, EngineError>;
    async fn self_check(&self) -> Result<EngineInfo, EngineError>;   // launch check
}
pub struct FfmpegEngine { ffmpeg: PathBuf, ffprobe: PathBuf }

// queue.rs
pub struct Queue { /* ... */ }
impl Queue {
    pub fn new(engine: Arc<dyn Engine>, workers: usize) -> (Queue, mpsc::UnboundedReceiver<Event>);
    pub fn add(&self, paths: Vec<PathBuf>, snapshot: Arc<Settings>) -> AddResult; // accepted / rejected / duplicates
    pub fn cancel(&self, id: JobId);
    pub fn cancel_all(&self);
    pub fn retry(&self, id: JobId);
    pub fn clear_completed(&self);
    pub async fn shutdown(self, grace: Duration);  // cancel and wait for cleanup
}
pub enum Event {
    Queued { id, path }, Measuring { id }, Normalizing { id, percent: f32 },
    Done { id, before_lufs, after_lufs, output: PathBuf },
    Failed { id, kind: FailureKind, detail: String },
    Cancelled { id }, Skipped { id, reason },
    Summary { total, done, failed, cancelled, active }, BatchFinished { summary },
}
pub enum FailureKind { Missing, Unreadable, OutputNotWritable, DiskFull, Other }
// EngineMissing is an app-level launch error, not a row failure.
```

Default worker count: `clamp(available_parallelism() / 2, 1, 4)` (decision 4). This is not exposed in the UI (§4.5). Both passes for a file run inside one worker task.

---

## 4. Engine details (decisions the workers must follow)

**FFmpeg build.** `engine.yml` builds the pinned FFmpeg release for each target with `--disable-everything` and then enables only what the app needs:

- **Demuxers and decoders:** wav, aiff, flac, mp3, mov/m4a (aac and alac), ogg (vorbis and opus), plus wma/asf if feasible under LGPL
- **Muxers and encoders:** the same formats. Use `libmp3lame`, `libopus`, `libvorbis`, FFmpeg's native `aac`, `flac`, `alac`, and PCM. All are LGPL/BSD-compatible.
- **Filters:** `loudnorm`, `aresample`, `aformat`, `anull`
- **Other:** the `null` muxer and the `-progress` support

The built artifacts go to an internal GitHub release, and `engine.lock.toml` records their SHA-256 hashes. `cargo xtask fetch-engine` downloads them and verifies each hash before placing them in `engine/bin/<triple>/` (git-ignored). A mismatch is a hard failure. The UI phase copies them into whatever layout its bundler needs.

**Two-pass invocation:**
1. **Probe:** `ffprobe -v error -print_format json -show_format -show_streams <in>`. This gives the codec, sample rate, channels, bit depth, bitrate, and duration.
2. **Measure:** `ffmpeg -hide_banner -nostdin -i <in> -map 0:a:0 -af loudnorm=I=..:TP=..:LRA=..:print_format=json -f null -`. Parse the final JSON object from stderr. Its `input_i` value is the "before" number.
3. **Normalize (D-27, D-28):** apply a plain linear gain, `-af volume=<gain>dB`, computed by `plan_gain`: `gain = target_I − input_i`, capped at `TP_ceiling − input_tp − 0.1 dB`. Also pass `-map 0:a:0`, `-map_metadata 0`, the codec and container args, `-progress pipe:1 -nostats -stats_period 0.1`, and `-y`. No resampling takes place, so the source sample rate is kept. The "after" numbers are computed as `input_i + gain` and `input_tp + gain`, which is exact for linear gain, and tests confirm them by re-measuring the output. *(Superseded: loudnorm's own second pass, which overshot the ceiling in dynamic mode after `-ar`.)*
4. **Progress** is `out_time_us / duration`, sent at most about 10 times a second per file.

**The "no lower quality" rule (§4.2)** applies when the output format is "same as input":

- **Lossless inputs** keep the same codec, sample format, and bit depth.
- **Lossy inputs** re-encode with the same codec at a bitrate no lower than the source's, rounded up to the encoder's next standard step. VBR sources use the encoder's high-quality VBR setting.

**Paths.** Arguments are passed as `OsStr` through `tokio::process::Command`. Never build a shell string. On Windows, canonicalize paths with the `dunce` crate to avoid `\\?\` prefixes.

**Process control (decision 5):**
- **Cancel:** kill the child, await its exit, then delete the partial file.
- **Kill on app death:** children must die if the app is force-quit.
  - **Windows:** all children are assigned to a Job Object with `KILL_ON_JOB_CLOSE`.
  - **Linux:** set `PR_SET_PDEATHSIG` in `pre_exec`. *Gotcha:* it fires when the **thread** that spawned the child exits, so spawn engine processes from one dedicated long-lived spawner thread, not from tokio's blocking pool.
  - **macOS:** there is no equivalent. Rely on the journal sweep below.
- **Journal:** before spawning, append `{pid, exe path, temp output path}` to `journal.json` in the app data dir, and remove the entry when the job ends. At launch, kill any listed PID that is still running **and** whose executable is our bundled ffmpeg (check with `sysinfo`). Then delete every listed temp file. This satisfies the acceptance check "force-quit leaves no partial files, next launch clean" on every OS.

**Output writing.** Always write to a hidden temp file in the **destination directory**, for example `.<stem>.loudnorm-<jobid>.partial.<ext>`. Rename it into place only after ffmpeg exits successfully. This gives atomic overwrite in overwrite mode and guarantees that a partial file never carries the final name.

---

## 5. Phases (Rust specifics on top of handoff §6)

The phase order and gates are unchanged from the handoff. The **Verify by running** column lists the commands the reviewer runs personally (handoff §8).

| Phase | Build | Verify by running |
|---|---|---|
| **1. Settings** | `settings.rs`: serde JSON, `directories::ProjectDirs` config dir, and `#[serde(default)]` so missing fields fall back individually. Range validation clamps each field and falls back per field: custom target −70…−5 LUFS, TP −9…0 dBTP, LRA 1…50 (confirm against the pinned FFmpeg's limits). A corrupt file is renamed to `settings.corrupt-<timestamp>.json` and defaults are used. Saves write atomically (`tempfile::NamedTempFile::persist` after `fsync`). | `cargo test -p loudnorm-core settings`: round trip, missing file, corrupt file, out-of-range values, unknown future `version`, read-only config dir (app still launches with defaults). |
| **2. Engine** | `engine/`: `FfmpegEngine`, JSON parsing of the stderr block, `-progress` parsing, the spawner thread, Job Object and PDEATHSIG, and `self_check` (runs `ffmpeg -version` and compares it to the pinned version). `xtask gen-fixtures` generates test tones with ffmpeg `lavfi sine`/`anoisesrc` at known levels. | A tone generated at a known level measures within ±0.1 LU of the expected value. A cancel test proves the ffmpeg PID is gone within 1 s, using `sysinfo`. Runs in CI on all 3 OSes against the pinned build. |
| **3. Pipeline** | `pipeline.rs`: preflight (input exists and opens for reading; output dir writable, checked by creating and deleting a probe file rather than reading permission bits), probe, measure, normalize, output naming and conflict policy, temp-then-rename, cleanup on every exit path (RAII guard). `errors.rs`: `FailureKind` mapping from `io::ErrorKind` and a stderr classifier. Keep the raw stderr as `detail`. | Output re-measures within ±0.5 LU of the target (D-08). One test per row of handoff §4.4: the fake engine injects disk-full and other failures, and the real engine covers missing, unreadable (chmod 000 / ACL deny), read-only output dir, and empty or corrupt files. A cancel test leaves no `*.partial.*` file. File names with spaces, CJK and emoji characters, and quotes and semicolons pass on all 3 OSes. |
| **4. Queue** | `queue.rs`: N worker tasks pull from an `async_channel`. A `CancellationToken` per job plus a parent token for cancel-all. Dedupe key is the canonical path among rows not yet cleared. Drop-time rejection: directories and non-allowlisted extensions. Each job captures the settings snapshot at drop time (decision 9). | The fake engine records peak concurrency in an atomic, and the test asserts peak = N and never more than N. Per-job event order is Queued → Measuring → Normalizing (monotonic) → terminal state, exactly once. Repeat the run 200 times with `cargo nextest run --retries 0` and a stress loop on a multi-thread runtime. Concurrency checking: Rust rules out data races at compile time, so the gate also runs the queue tests under **ThreadSanitizer** (nightly, Linux CI job) to catch logic races in `unsafe` or FFI paths. |
| **5. Interface** | `app/` (GPUI): the launch sequence (instance lock, journal recover, engine, queue), the main window (idle and working), queue rows for every state, the settings screen (autosave, `sanitized()`), drop and browse, reveal, close confirmation, and an app-level engine error view. A view model reduces queue `Event`s into rows; it is pure Rust and unit-tested. UI actions call `Queue` methods (one-way flow, decision 6). `cargo-packager` produces dev packages, built by a `app-build.yml` CI workflow. | View-model unit tests. The handoff §3 flow is checked by hand: macOS by the owner, Linux Wayland and X11 by agents with real drags (as in the spike), and Windows on the owner's VM. The Windows check is the first interactive Windows check (D-12). |
| **6. Hardening** | Batch notification only when `!window.is_focused()`. The launch `self_check` failure replaces the drop zone with EngineErrorView. Close confirmation handles `WindowEvent::CloseRequested` and macOS `RunEvent::ExitRequested` (Cmd+Q). On confirm, call `queue.shutdown(2 s)` and then exit. Log via `tracing` and `tracing-subscriber` to a size-capped rotating file (`file-rotate`, 2 × 1 MB) in the app's data dir: app version, OS, engine version, and every failure detail. Journal sweep at launch. | Every acceptance check in handoff §7, run on all 3 OSes. The checks include 40 files kept responsive, a 3-hour file with cancel under 1 s, and a force-quit (`kill -9` / Task Manager) mid-batch followed by relaunch: no partials, no orphan ffmpeg. |
| **7. Release** | `release.yml`: on a `v*` tag, a matrix runs `xtask fetch-engine` and `verify-engine`, then builds with `cargo-packager` (and signs once accounts exist, D-10). Outputs: NSIS `.exe`, a `.dmg` per architecture (sidecars signed with the app, then notarized once signing exists), and `.AppImage` + `.deb`. The draft GitHub release is created **unpublished**. | Install on clean machines with no developer tools (Windows 11, macOS, Ubuntu and Fedora), then run the single-file acceptance check. The owner publishes (handoff §9). |

**Concurrency rule for UI work:** no core call ever blocks the GPUI main thread. The queue runs on its own tokio runtime owned by the app, and events are forwarded to the UI thread.

---

## 6. CI (from Phase 1 on)

`ci.yml` runs on Linux on every push, and on Windows and macOS for pull requests to `dev` (the integration branch) and `master` (the repo is private, so macOS minutes bill at 10× and Windows at 2×; `Swatinem/rust-cache` keeps runs short). It runs `cargo fmt --check`, `cargo clippy -D warnings`, and `cargo nextest run` (with `xtask fetch-engine` first, so integration tests run against the pinned FFmpeg). It also runs `cargo deny check licenses advisories` to catch GPL or AGPL crates entering the app. `engine.yml` runs only when `engine/` changes.

---

## 7. Decision log

Moved to [`decision-log.md`](decision-log.md), the single source of decisions.

---

## 8. Open questions for the owner (handoff §9)

**Answered 2026-11-25:**
- **Signing:** deferred. Prototype builds are unsigned (D-10).
- **Cover art:** dropped in v1, confirmed (D-09).
- **App identity:** `loudnorm` (D-11).

**Still open:**
1. **Signing accounts** (when moving past prototypes; costs money, needs approval):
   - **macOS:** the Apple Developer Program (USD 99/yr) is needed for Developer ID signing and notarization.
   - **Windows:** Azure Trusted Signing or an OV certificate avoids SmartScreen warnings.

## 9. Open risks

- **GPUI lineage and churn (D-12).** `gpui-pre` is a weekly snapshot published by one account, and `gpui-kit` ships breaking minors every 1–3 weeks. Stay on the exact pins; bump only deliberately, with the supply-chain diff script from the spike.
- **Interactive Windows behaviour is unverified** until the Phase 5 gate (the owner waived it for the spike).
- **Long-file progress.** Formats without a reliable duration (some VBR MP3s without a Xing header) show indeterminate progress. Fall back to bytes read if `duration` is missing.
- **The FFmpeg build matrix is the longest pole in CI.** Start `engine.yml` in parallel with Phase 1 so Phase 2 isn't blocked.
