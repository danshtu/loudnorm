# Module 4 — The `normalize` Package: Per-File Pipeline

**Goal:** One function that takes a file + config and produces a normalized output — with pre-flight checks, output-path rules, error mapping, and cleanup.
**Est. time:** 3–4 hours

---

## Concepts you'll learn
- Designing a pipeline with typed error taxonomy
- Filepath manipulation across OSes (`path/filepath`)
- Progress reporting via callbacks
- Mapping raw subprocess failures to user-facing errors

---

## Tasks

### 4.1 The public API
```go
type Result struct {
    OutputPath string
    Before, After float64   // measured LUFS, e.g. -23.4 → -14.0
}

type Progress struct {
    Stage   Stage    // StageAnalyzing | StageNormalizing
    Percent float64  // 0–100, only meaningful in StageNormalizing
}

func File(ctx context.Context, input string, cfg config.Config,
          onProgress func(Progress)) (Result, error)
```

### 4.2 Typed errors (PRD §7)
```go
type Error struct {
    Code   Code    // unsupported_format, file_missing, ...
    Msg    string  // the human message from the taxonomy table
    Stderr string  // raw ffmpeg stderr for the Details expander
}
func (e *Error) Error() string
```
Write `func mapError(err error, stderr string) *Error` that pattern-matches stderr ("Invalid data found", "No space left", …) and context cancellation (`errors.Is(err, context.Canceled)` → `cancelled`) down to the taxonomy. `unknown` is the honest fallback — never guess.

### 4.3 Pre-flight checks (before any ffmpeg spawn)
1. Input exists and is readable → `file_missing` / `file_unreadable`.
2. Output directory resolvable and writable (create a temp file, delete it) → `output_unwritable`.

### 4.4 Output path resolution
`func OutputPath(input string, cfg config.Config) (string, error)` implementing PRD §5:
- Mode alongside vs fixed directory.
- Suffix insertion before the extension (`song.wav` → `song_normalized.wav`).
- Conflict rules: `rename_counter` → `song_normalized (2).wav`; `skip` → a sentinel; `overwrite` → as-is.
- Format rule: same-as-input keeps the extension; force-WAV/FLAC swaps it.

Pure function. Test it hard — this is where user data safety lives.

### 4.5 The pipeline
1. Pre-flight.
2. `onProgress(StageAnalyzing)` → run pass 1 → parse measurements.
3. `onProgress(StageNormalizing, 0)` → run pass 2, parsing ffmpeg's `time=HH:MM:SS.xx` stderr lines against the input duration to compute percent. (Get duration from pass 1's stderr `Duration:` line, or run `ffprobe` — bundled builds include it. Parsing pass-1 output is simpler; do that.)
4. Verify output file exists and is non-empty.
5. On any failure or cancellation: **delete the partial output file** (with the Windows retry from Module 3), then return the mapped error.
6. Return `Result{OutputPath, Before: m.InputI, After: cfg.TargetLUFS}`.

### 4.6 Lossy bitrate matching (PRD §5)
For same-as-input on lossy formats (mp3/aac/ogg/opus): read the input bitrate (pass-1 stderr has a `bitrate:` line) and pass `-b:a` on pass 2, with a sane floor (e.g. 128k). For WAV/FLAC, use the appropriate encoder defaults. Keep this in one function so the rules are auditable.

### 4.7 Tests
- `OutputPath`: table-driven across all mode × conflict × format combinations. Use `t.TempDir()` with pre-created conflict files.
- `mapError`: fixtures of real stderr → expected codes.
- Integration (short-guarded): sine-wave file end to end; assert result loudness; assert partial-output cleanup on a cancelled ctx.

---

## ✅ Checkpoint
- [ ] End-to-end: a real file normalizes and the row data (before/after LUFS) is correct
- [ ] Cancel mid-pass-2 leaves **no partial file** on disk
- [ ] Every taxonomy code is reachable by at least one test
- [ ] Progress callback fires with plausible percentages on a ≥1-minute file

## 🤔 Instructor questions
1. Why is `OutputPath` a pure function instead of something that touches the disk?
2. There's a race in check-then-create conflict handling (two workers, same output name). Does it matter at worker-pool sizes of ≤4? What's the cheap mitigation? (Hint: `O_EXCL`.)
3. Why compute pass-2 progress from `time=` lines instead of loudnorm's own output?

## ⚠️ Pitfalls
- `filepath.Ext` includes the dot; suffix insertion off-by-one is the classic bug here.
- ffmpeg writes `time=N/A` briefly at start — guard the parser.
- Don't trust exit code 0 alone; a zero-byte output with exit 0 can happen on some malformed inputs. Hence step 4.
