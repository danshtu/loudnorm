# Brief S: Workspace scaffold and CI

**Profile:** Sonnet 5.5 · **Branch:** `phase-s-scaffold` · **Blocks:** P1, E, SP (they all start from this on `dev`)

## Goal

Create the empty Cargo workspace and CI so that later tracks can work in parallel without editing the same root files. No product logic.

Read: `docs/briefs/README.md` (rules), build plan §2 (layout) and §6 (CI).

## Deliver (only these paths)

- **`Cargo.toml`:** the workspace root.
  - `members = ["crates/*", "xtask"]` and `exclude = ["spikes"]`
  - `resolver = "3"`
  - `[workspace.package]` with `edition = "2024"`, `publish = false`, `version = "0.1.0"`
  - `[workspace.lints]` with `rust.unsafe_code = "warn"` and `clippy.all = "warn"`
- **`rust-toolchain.toml`:** pin the exact stable version installed here (`rustc --version`), with components `clippy` and `rustfmt`.
- **`crates/loudnorm-core/`:** a library crate.
  - `lib.rs` has a crate doc comment ("UI-independent core: settings, engine, pipeline, queue") and one trivial unit test so `nextest` has something to run.
  - **No dependencies yet.** Later phases add their own.
- **`xtask/`:** a binary crate, plus the `.cargo/config.toml` alias `xtask = "run --package xtask --"`.
  - Subcommands `fetch-engine`, `verify-engine`, and `gen-fixtures` print "not implemented yet" and exit with code 2. Unknown subcommands print usage and exit with code 1.
  - Plain `std::env::args`, no clap.
- **`deny.toml`** for cargo-deny.
  - **Licences:** allow MIT, Apache-2.0, Apache-2.0 WITH LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0, MPL-2.0, and CC0-1.0. Deny everything else, including all GPL, LGPL, and AGPL crates. FFmpeg is a separate process, never a crate.
  - **Private crates:** ignore them (`[licenses.private] ignore = true`).
  - **Advisories:** on.
  - **Bans:** `multiple-versions = "warn"`.
- **`.github/workflows/ci.yml`:**
  - **Triggers:** `push` to any branch runs a **Linux** job. `pull_request` targeting `dev` or `master` runs a **matrix** of `ubuntu-latest`, `macos-latest`, and `windows-latest`.
  - **Steps:** checkout, `dtolnay/rust-toolchain` (reading the pinned toolchain file), `Swatinem/rust-cache`, then `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo nextest run --workspace` (install it with `taiki-e/install-action`).
  - **cargo-deny:** a separate Linux-only job using `EmbarkStudios/cargo-deny-action` with `check licenses advisories bans`.
  - **Limits:** `concurrency` (group by workflow+ref, cancel-in-progress) and `timeout-minutes: 20` on every job.
  - The repo is private and macOS minutes bill at 10×, so keep it lean: no extra jobs and no scheduled runs.
- **`README.md`:** add a short "Build" section with `cargo nextest run` and `cargo xtask <cmd>`. Do not change anything else in the README.

Do **not** create `app/`, `engine/`, `spikes/`, or any module files in `loudnorm-core`. Other tracks own those.

## Gate (run all of these yourself)

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace
cargo deny check licenses advisories bans
cargo xtask fetch-engine ; echo "exit=$?"     # expect "not implemented yet", exit=2
```

Plus: push and open the draft PR. **CI is green on all three OSes for the PR.** Use `gh pr checks <n> --watch` and paste the final status in your report.
