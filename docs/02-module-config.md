# Module 2 — The `config` Package

**Goal:** Load, default, validate, and atomically persist user preferences.
**Est. time:** 2–3 hours

---

## Concepts you'll learn
- Struct tags and JSON marshalling
- Atomic file writes (temp + rename)
- Designing for forward migration with a `version` field
- Table-driven tests in Go

---

## Tasks

### 2.1 Define the types
In `config/config.go`, model the schema from PRD §6. Suggested shape:

```go
type Config struct {
    Version  int      `json:"version"`
    Loudness Loudness `json:"loudness"`
    Output   Output   `json:"output"`
    Behavior Behavior `json:"behavior"`
    UI       UI       `json:"ui"`
}
```

Use typed string constants for enums (`PresetStreaming`, `ModeAlongside`, `ConflictRenameCounter`, …) rather than raw strings — you'll thank yourself in the UI module.

### 2.2 Defaults
Write `func Default() Config` returning exactly the PRD §5 defaults. This is the single source of truth for defaults — the UI must never hardcode them.

### 2.3 Path resolution
`func Path() (string, error)` → `os.UserConfigDir()` + `/loudnorm/config.json`. Create the directory with `os.MkdirAll` on first save.

### 2.4 Load
`func Load() Config` with these rules (PRD §6):
- File missing → return `Default()` (no error to the caller).
- File corrupt/unparseable → return `Default()` (log it, don't crash).
- File valid but `Version` unknown → return `Default()` for now; leave a `// TODO migrate` hook.
- After unmarshal, run a `normalize()` step that clamps insane values (e.g. LUFS outside −70..0, empty suffix when mode is suffix).

### 2.5 Save — atomically
`func Save(c Config) error`:
1. Marshal with indent.
2. Write to `config.json.tmp` in the same directory.
3. `os.Rename` over the real file.

Same-directory matters: rename across filesystems isn't atomic.

### 2.6 Tests (`config/config_test.go`)
Table-driven where sensible. Use `t.TempDir()` and inject the path (either make `Load`/`Save` take a path, or a small `Store{dir string}` type — the latter is cleaner).
- Round-trip: Save then Load returns an equal struct.
- Missing file → defaults.
- Corrupt JSON (`{"version": `) → defaults, no panic.
- Clamping: absurd LUFS in file → clamped after load.

Run `go test ./config/ -v`.

---

## ✅ Checkpoint
- [ ] All four test cases pass
- [ ] Deleting the config file and re-running the app regenerates it
- [ ] `git commit -m "module 2: config"`

## 🤔 Instructor questions
1. Why store both `preset` **and** `target_lufs` instead of deriving one from the other?
2. What breaks if you write directly to `config.json` and the process is killed mid-write?
3. Why is returning defaults (instead of an error) the right call for a corrupt config in *this* app — and when would that be the wrong call?

## ⚠️ Pitfalls
- `os.UserConfigDir()` can fail (rare, headless setups) — decide the fallback (temp dir? in-memory only?).
- Don't export mutable package-level config state; pass `Config` values around explicitly. You'll wire live updates in Module 6.
