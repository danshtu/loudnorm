# Brief P4: Queue

**Profile:** Opus 5.5 · **Branch:** `phase-4-queue` · **Starts after:** P3 is merged · **Blocks:** P5 (the handoff says not to start the interface until P1 to P4 pass)

## Goal

Run many dropped files through the P3 pipeline with bounded parallelism, cancellation, duplicate handling and a one-way event stream. There is still no UI. Everything must be testable and must pass under concurrency checking.

Read:
- `docs/briefs/README.md` (rules)
- handoff §3 (flow), §4.3 (row states), §4.4 (drop-time rejection, duplicates), §5 decisions 4, 5, 6 and 9, and §7 (the 40-file check)
- build plan §3: the `Queue` / `Event` shapes are **frozen**; additions are allowed
- `docs/decision-log.md`: D-05, D-07, D-30, D-34, D-36, and **D-38** (`protect_inputs` and `release_batch`)

## Deliver (only these paths)

- `crates/loudnorm-core/src/queue.rs` (or `queue/`), plus `pub mod queue;`
- `crates/loudnorm-core/src/instance.rs`: the single-instance lock (see 8)
- `crates/loudnorm-core/tests/queue*.rs`, reusing P3's fake engine
- `.github/workflows/ci.yml`: add one **Linux-only** ThreadSanitizer job that runs the queue tests on nightly Rust (`-Zsanitizer=thread`, `-Zbuild-std`). Keep it lean, because Linux minutes are the cheap ones.
- `crates/loudnorm-core/Cargo.toml`: no new dependencies unless they are justified in the report

## Requirements

1. **API** (build plan §3), with these additions:
   - `QueueConfig { workers, journal_path, bundled_ffmpeg }`
   - `Queue::start()`, for when *start on drop* is off
   - `Event::Verifying { id }`
   - `Done` carries `after_is_estimate`, `limited_by_peak` and `warnings`
   - `Event::EngineBroken { detail }`
   - `Event::Highlight { id }`, for duplicate drops
   - `Skipped`
2. **Workers (decision 4):** the default is `clamp(available_parallelism / 2, 1, 4)`, and it is not user-facing. Both passes of a file run inside one `pipeline::run` call on one worker. Never run more than N jobs at once.
3. **`add(paths, snapshot)`** returns `AddResult { accepted, rejected, duplicates }`.
   - **Rejected** (folders, non-audio, using `pipeline::is_supported_input`) are never queued. Each rejection carries a short reason for the brief notice.
   - **Duplicates** match on canonical path among rows not yet cleared. They are not queued: `duplicates` holds the existing row ids, and an `Event::Highlight` is emitted for each.
   - **Accepted** files call `PipelineCtx::protect_inputs` (D-38) and capture the snapshot taken **at drop time** (decision 9).
   - If the snapshot's *start on drop* is off, accepted rows stay Waiting until `start()` is called.
4. **Events (decision 6)** come only from the queue's side, on one ordered channel. For each job the order is:
   1. `Queued`
   2. then `Measuring`, `Normalizing(%)` (monotonic) and `Verifying` as they happen
   3. then **exactly one** terminal event: `Done`, `Failed`, `Cancelled` or `Skipped`

   A `Summary` event follows every state change and carries total, done, failed, cancelled, skipped and active counts. `BatchFinished { summary }` is sent once, when the queue goes from active to idle.
5. **Failures never stop the batch.** A `Failed` job doesn't affect the others.
6. **`EngineBroken`:** on the first such outcome, emit `Event::EngineBroken` once and stop starting new jobs. Waiting jobs stay Waiting, and running jobs finish or get cancelled by the app.
7. **Cancel, retry and clear:**
   - **`cancel(id)`:** a Waiting job becomes `Cancelled` immediately. A running job's token fires, and `Cancelled` arrives once the pipeline has cleaned up.
   - **`cancel_all()`:** cancels every job promptly.
   - **`retry(id)`:** only for `Failed` or `Cancelled` jobs. It re-runs with the job's **original** snapshot.
   - **`clear_completed()`:** removes Done, Failed, Cancelled and Skipped rows. When no jobs are active or waiting afterwards, call `release_batch()` (D-38).
   - **`shutdown(grace)`:** cancel everything, then wait for cleanup up to `grace`.
8. **Single instance (open risk from P3):** two app instances would kill each other's engine children through the journal sweep. Add `instance::acquire(app_data_dir) -> Result<InstanceLock, AlreadyRunning>`, an exclusive lock on a lock file, released on drop and by the OS on a crash. Document that the app must hold it **before** running `journal::sweep`. P5 wires it up.
9. **Thread safety:** the queue is `Send + Sync`, and calls from any thread are safe. Hold no locks across `.await` points that could deadlock with event delivery. An unread event channel must never block workers (the channel is unbounded, as frozen).

## Gate (run all of these yourself)

```
cargo xtask fetch-engine
CI=true cargo nextest run --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses advisories bans sources
```

The tests must include:
- **Parallelism:** the fake engine records concurrency in an atomic. With N workers and 3N jobs, peak concurrency is exactly N and never more. With the default config on 4 cores N = 2, and on a 16-core runner N = 4.
- **Event order:** for 40 jobs of mixed outcomes (Done, Failed, Cancelled, Skipped), each job's events follow the order in 4, with exactly one terminal event. Every `Summary` is consistent with the events so far, and `BatchFinished` is sent exactly once. **Run this test 200 times** in a loop on a multi-thread runtime.
- **Duplicates and rejection:**
  - the same file dropped twice, including via a symlink or a different spelling, is queued once and highlighted
  - a folder or `.txt` is rejected with a reason
  - after `clear_completed`, the same file can be queued again
- **Cancellation:** `cancel_all` with 40 jobs (fake engine with slow jobs) leaves every job Cancelled within 1 s. With the real engine, cancelling 6 running files leaves no partial files and no ffmpeg processes.
- **Retry** uses the original snapshot, which a settings change between drop and retry doesn't affect. **Start on drop off** keeps jobs Waiting until `start()`.
- **`EngineBroken`** is sent once, and no new jobs start after it.
- **Single instance:** a second `acquire` in another process fails while the first holds the lock, and succeeds after the first exits or is killed.
- **Real-engine smoke:** 6 small files of mixed formats, one of them corrupt, run with the default settings. 5 come out Done and re-measure at the target, and 1 is Failed "Can't read this file".
- **ThreadSanitizer:** the CI job is green, and no data-race reports appear.

CI is green on all three OSes, plus the TSan job.
