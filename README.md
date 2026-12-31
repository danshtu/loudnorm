# Loudnorm Live

A native desktop audio launcher, leveler, and waveform guide for live events (macOS, Linux, Windows). Every song plays at your chosen house loudness (EBU R128), with instant launch, smooth crossfades, seamless Continue chains, glowing stereo LED metering, and self-contained `.loudnormset` sets.

**Stack:** Rust · GPUI (`gpui` 0.3 + `gpui-kit` 1.0) · `cpal` · `ebur128` · `rubato` · bundled, pinned LGPL FFmpeg 9.1.

## Branches

Phase work lands on `dev` (integration) after its gate passes and an independent review. The owner merges `dev` into `master`.

## Docs

| File | Purpose |
|---|---|
| [`docs/00-agent-handoff.md`](docs/00-agent-handoff.md) | The spec: product, requirements, architecture decisions, phases, acceptance checks. Authoritative for the batch app; `02`–`05` are for Live. |
| [`docs/02-live-player-brief.md`](docs/02-live-player-brief.md) | **Loudnorm Live**, the new direction: live launcher, leveler and waveform guide. It replaces the batch app at release. Start here for new work. |
| [`docs/03-live-technical-design.md`](docs/03-live-technical-design.md) | Live: how it's built, and the measurements behind it. |
| [`docs/04-live-ui-spec.md`](docs/04-live-ui-spec.md) | Live: layout, colours, texts and keys, with screenshots. |
| [`docs/05-live-build-plan.md`](docs/05-live-build-plan.md) | Live: setup on a Mac or Linux, phases and gates. |
| [`docs/01-rust-build-plan.md`](docs/01-rust-build-plan.md) | Phase 0 result: stack choice, repo layout, core interfaces, per-phase Rust work and gates, open questions. |
| [`docs/decision-log.md`](docs/decision-log.md) | Every decision not dictated by the spec, with its reason and phase. |
| [`docs/ACCEPTANCE.md`](docs/ACCEPTANCE.md) | The handoff §7 acceptance checks, per OS, with their evidence. |
| `docs/briefs/` | The brief given to each worker agent, one per phase. |

## Status

**All phases (S, P1–P7, E) merged to `dev`.** Releases: see `docs/RELEASING.md`. Before the first public release: see "Before the first public release" in `docs/briefs/BACKLOG.md`.

## Build

```sh
cargo nextest run                      # full workspace test suite
cargo run -p loudnorm-app              # run Loudnorm Live in dev mode
app/scripts/package-macos-local.sh     # build Loudnorm Live.app and .dmg on macOS
cargo xtask <cmd>                      # fetch-engine | verify-engine | gen-fixtures
```
