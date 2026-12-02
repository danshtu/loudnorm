# Loudnorm

A small desktop app for Windows, macOS, and Linux that normalizes audio files to a consistent loudness (EBU R128, two-pass FFmpeg `loudnorm`). Drop files on the window; get normalized copies saved next to the originals.

**Stack:** Rust · GPUI (gpui-pre + gpui-kit) · bundled, pinned LGPL FFmpeg 9.1.

## Branches

Phase work lands on `dev` (integration) after its gate passes and an independent review. The owner merges `dev` into `master`.

## Docs

| File | Purpose |
|---|---|
| [`docs/00-agent-handoff.md`](docs/00-agent-handoff.md) | The spec: product, requirements, architecture decisions, phases, acceptance checks. Authoritative. |
| [`docs/01-rust-build-plan.md`](docs/01-rust-build-plan.md) | Phase 0 result: stack choice, repo layout, core interfaces, per-phase Rust work and gates, open questions. |
| [`docs/decision-log.md`](docs/decision-log.md) | Every decision not dictated by the spec, with its reason and phase. |
| [`docs/ACCEPTANCE.md`](docs/ACCEPTANCE.md) | The handoff §7 acceptance checks, per OS, with their evidence. |
| `docs/briefs/` | The brief given to each worker agent, one per phase. |

## Status

Merged to `dev`: S, P1–P4 (core), E (pinned FFmpeg 9.1), P5 (GPUI interface), P6 (hardening, §7 acceptance in `docs/ACCEPTANCE.md`). Next: P7 (release). Owner hand checks on macOS/Windows pending (`app/CHECKLIST.md`).

## Build

```
cargo nextest run          # tests
cargo xtask <cmd>          # fetch-engine | verify-engine | gen-fixtures
```
