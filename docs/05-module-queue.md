# Module 5 — The `queue` Package: Worker Pool & Job State

**Goal:** A concurrent batch processor: N workers, cancellable jobs, state events consumed by a single listener.
**Est. time:** 3–4 hours

---

## Concepts you'll learn
- Worker pools with channels
- Per-job context trees (app cancel vs row cancel)
- The "events up, state down" pattern for UI threads
- Deduplication and lifecycle state machines

---

## Design (PRD §8)

```
 Add(paths) ──▶ dedupe ──▶ jobs chan ──▶ [worker × N] ──▶ events chan ──▶ UI
                                            │
                                     normalize.File(ctx, ...)
```

- Workers: `min(runtime.NumCPU()/2, 4)`.
- One events channel; **only the UI goroutine consumes it**. The queue package never touches Fyne.

## Tasks

### 5.1 Types
```go
type State int // StateQueued, StateAnalyzing, StateNormalizing,
               // StateSuccess, StateFailed, StateCancelled

type Job struct {
    ID     int
    Input  string
    cancel context.CancelFunc
}

type Event struct {
    JobID   int
    State   State
    Percent float64           // for StateNormalizing
    Result  *normalize.Result // set on success
    Err     *normalize.Error  // set on failure
}

type Manager struct { /* jobs chan, events chan, seen map[string]int, mu, parent ctx ... */ }

func New(cfg config.Config) *Manager
func (m *Manager) Events() <-chan Event
func (m *Manager) Add(paths []string) []AddOutcome  // enqueued / duplicate / not_audio / is_dir
func (m *Manager) CancelJob(id int)
func (m *Manager) CancelAll()
```

### 5.2 Add-time validation
Per PRD §7's additional cases:
- Extension allowlist for v1: wav, flac, mp3, m4a/aac, ogg, opus, aiff. Not on the list → `not_audio` outcome (UI shows a toast, never enqueues).
- Directory dropped → `is_dir` outcome for now (v1: rejected with a toast; recursion is a v2 feature — note it).
- Absolute-path dedupe via the `seen` map → `duplicate` outcome (UI flashes the existing row). Decide: does a *finished* file count as duplicate? (Suggestion: allow re-adding after success/failure — clear from `seen` on terminal state.)

### 5.3 Workers
Each worker loop:
1. Receive job (or return when jobs chan closes / parent ctx done).
2. Derive `jobCtx, cancel := context.WithCancel(parent)`; store cancel on the job (mutex-guarded map `id → cancel`).
3. Emit `StateAnalyzing`, call `normalize.File` with a progress callback that forwards `StateNormalizing` + percent events.
4. Emit terminal event (success / failed / cancelled from the error code).
5. Remove from cancel map; update `seen` per your 5.2 decision.

### 5.4 Cancellation semantics
- `CancelJob(id)`: running → cancel its ctx; still queued → mark so the worker skips it and emits `StateCancelled` immediately (a `cancelled` set checked at dequeue is the simple way).
- `CancelAll()`: cancel queued-skips *and* every running ctx. The parent ctx cancels on app shutdown.

### 5.5 Live config
Jobs snapshot the config **at enqueue time** (pass `cfg` in the Job). Mid-batch settings changes affect newly added files only — simpler and less surprising.

### 5.6 Tests
Inject a fake pipeline function (`func(ctx, input, cfg, onProgress) (Result, error)`) so tests don't need ffmpeg:
- N slow fake jobs, M workers → assert max concurrency observed == M.
- Cancel a queued job → `StateCancelled` without the pipeline running.
- Cancel a running job → pipeline ctx observed as cancelled.
- Duplicate add → `duplicate` outcome, single enqueue.
- Event ordering per job: Queued → Analyzing → (Normalizing×k) → terminal.
Run all of it with `go test -race ./queue/`.

---

## ✅ Checkpoint
- [ ] `-race` passes on every test
- [ ] Concurrency cap verified by test, not by eyeballing
- [ ] A CLI smoke test (temporary `main`) that adds 6 real files and prints events proves the whole backend works **with zero UI code**

## 🤔 Instructor questions
1. Why must only one goroutine consume events, and what breaks if two do?
2. Why snapshot config at enqueue instead of reading live config in the worker?
3. What happens if the events channel consumer is slow — should workers block, or should you buffer/drop progress events? (Progress events are droppable; terminal events are not. How would you implement that distinction?)

## ⚠️ Pitfalls
- Unbuffered events channel + no consumer during tests = deadlock. Buffer it or always drain.
- Storing `cancel` funcs without a mutex is a race the detector *will* catch.
- Don't close the events channel while workers might still send; close jobs, wait on a `sync.WaitGroup`, then close events.
