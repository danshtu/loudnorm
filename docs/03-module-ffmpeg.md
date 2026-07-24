# Module 3 — The `ffmpeg` Package: Process Runner & Pass-1 Parsing

**Goal:** Run ffmpeg as a cancellable subprocess, capture stderr, and parse loudnorm's pass-1 JSON.
**Est. time:** 3–4 hours. This is the load-bearing module.

---

## Concepts you'll learn
- `os/exec` with `exec.CommandContext` (cancellation kills the process)
- Capturing and parsing stderr streams
- The EBU R128 / loudnorm two-pass model
- Extracting structured data from noisy log output

---

## Background: how loudnorm two-pass works

**Pass 1 (analyze):** ffmpeg scans the file and prints measured loudness values as a JSON block on **stderr**, mixed with normal log lines:

```
ffmpeg -hide_banner -i input.wav \
  -af loudnorm=I=-14:TP=-1.0:LRA=11:print_format=json \
  -f null -
```

The tail of stderr contains something like:
```json
{
  "input_i": "-23.41", "input_tp": "-4.12",
  "input_lra": "6.30", "input_thresh": "-33.55",
  "target_offset": "0.31", ...
}
```
Note: **values are strings**, not numbers.

**Pass 2 (apply):** re-run with the measured values fed back, which enables linear (higher-quality) normalization:

```
-af loudnorm=I=-14:TP=-1.0:LRA=11:measured_I=-23.41:measured_TP=-4.12:\
measured_LRA=6.30:measured_thresh=-33.55:offset=0.31:linear=true
```

Run both commands **manually in your terminal first** on a real audio file. Don't write Go until you've seen the raw output with your own eyes.

---

## Tasks

### 3.1 Binary resolution
`func Resolve() (string, error)`:
- Look for a bundled binary relative to the executable (`os.Executable()` → dir → platform-specific relative path; stub the exact layout for now).
- Fall back to `exec.LookPath("ffmpeg")` **in dev builds only** (use a build tag or an env var like `LOUDNORM_DEV=1`).
- Not found → a sentinel error mapping to the `ffmpeg_missing` taxonomy code.

### 3.2 The runner
```go
type Runner struct{ Bin string }

func (r *Runner) Run(ctx context.Context, args []string) (stderr string, err error)
```
- `exec.CommandContext(ctx, r.Bin, args...)`
- Capture stderr into a buffer (cap it — say 256 KB, keep the tail — so a pathological file can't eat RAM).
- Return stderr **even when err != nil**; error mapping needs it.
- Verify: cancelling ctx mid-run actually kills the process (test with a large file).

### 3.3 Pass-1 measurement types + parsing
```go
type Measurements struct {
    InputI, InputTP, InputLRA, InputThresh, TargetOffset float64
}

func ParseMeasurements(stderr string) (Measurements, error)
```
Strategy per PRD §9: find the **last** `{` ... matching `}` block in stderr, unmarshal into a struct of `string` fields, then `strconv.ParseFloat` each. Don't regex the whole log; find the block boundaries, then use `encoding/json`.

### 3.4 Command builders
Pure functions — no I/O, fully unit-testable:
```go
func Pass1Args(input string, target LoudnessTarget) []string
func Pass2Args(input, output string, target LoudnessTarget, m Measurements) []string
```
`LoudnessTarget` = `{I, TP, LRA float64}` — construct it from `config.Config` at the call site; keep this package config-agnostic.

Include in both: `-hide_banner`, `-nostdin`. In pass 2: `-map_metadata 0` (preserve tags), and codec/bitrate flags per the "same as input" rule — for now hardcode `-c:a` copy-appropriate behavior for WAV and revisit lossy bitrate matching in Module 4.

### 3.5 Tests
- `ParseMeasurements` against 3 fixtures: real captured stderr (paste from your terminal run), stderr with the JSON absent → error, stderr with junk after the JSON.
- `Pass1Args`/`Pass2Args` golden tests: exact expected slices.
- An integration test (guarded by `testing.Short()`) that runs real ffmpeg on a generated file:
  `ffmpeg -f lavfi -i "sine=frequency=440:duration=3" test.wav` — generate it in `TestMain` or a fixture script.

---

## ✅ Checkpoint
- [ ] You've run both passes by hand in a terminal and inspected stderr
- [ ] `ParseMeasurements` passes all fixtures
- [ ] Integration test normalizes the sine file and the output's measured loudness ≈ target (verify by running pass 1 *on the output*)
- [ ] Cancelling a context kills a running ffmpeg (check with your OS process viewer)

## 🤔 Instructor questions
1. Why does loudnorm print JSON to stderr rather than stdout?
2. Why is `linear=true` two-pass better quality than single-pass dynamic mode?
3. What happens to a cancelled ffmpeg's partially-written output file — and whose job is cleanup? (You'll implement the answer in Module 4.)

## ⚠️ Pitfalls
- Forgetting `-nostdin`: ffmpeg can block waiting on stdin inside a GUI app.
- JSON numbers-as-strings — direct unmarshal into float64 fails.
- On Windows, killed processes can leave the output file locked briefly; retry deletion with a short backoff.
