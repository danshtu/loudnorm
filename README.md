# Loudnorm — Build-It-Yourself Course

A project course for building a cross-platform audio loudness normalizer in Go + Fyne, wrapping FFmpeg's `loudnorm` filter. You write all the code by hand; these docs are your PRD and instructor.

## Order

| # | File | What you build | Est. |
|---|---|---|---|
| 0 | `00-PRD.md` | Read first — the authoritative spec | 30 min |
| 1 | `01-module-setup.md` | Environment + Fyne window + file drop | 1–2 h |
| 2 | `02-module-config.md` | Preferences: load/save/defaults/tests | 2–3 h |
| 3 | `03-module-ffmpeg.md` | Subprocess runner + pass-1 JSON parsing | 3–4 h |
| 4 | `04-module-normalize.md` | Per-file pipeline, errors, output paths | 3–4 h |
| 5 | `05-module-queue.md` | Worker pool, cancellation, events | 3–4 h |
| 6 | `06-module-ui.md` | Both screens, all row states | 4–6 h |
| 7 | `07-module-polish.md` | Notifications, logging, torture tests | 2–3 h |
| 8 | `08-module-packaging.md` | Bundling, signing, CI releases | 4–8 h |

Total: roughly 25–35 hours. Modules 2–5 are pure backend — fully testable before any UI exists, which is deliberate.

## How to work each module

1. Read the module top to bottom before typing anything.
2. Do the tasks in order; each checkpoint gates the next module.
3. Answer the 🤔 instructor questions — in writing, even briefly. They target the *why* behind each design decision, which is what transfers to your next project.
4. When stuck, bring me (Claude) the module number, the task, what you tried, and the error. I'll coach — hints before answers — unless you ask for the solution outright.

## Rules of the course

- **No copy-pasting generated code.** The snippets in the modules are signatures and shapes, not solutions — that's intentional.
- **Checkpoints are real.** `-race` failures and skipped tests compound; don't carry debt forward.
- **The PRD wins.** If a module and the PRD ever seem to conflict, the PRD is authoritative — and tell me so I can fix the module.
