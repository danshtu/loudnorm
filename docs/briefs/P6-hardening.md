# Brief P6: Hardening

**Profile:** Opus 5.5 · **Branch:** `phase-6-hardening` · **Starts after:** P5 merged · **Blocks:** P7

## Goal

Make the app trustworthy. That means notifications, a launch check that proves the engine works, the local log, and a stress pass. Then prove **every acceptance check in handoff §7**. Automate as much of §7 as possible, so it runs on all three OSes in CI rather than depending on hand testing.

Read:
- `docs/briefs/README.md` (rules)
- **`docs/briefs/BACKLOG.md` → "P6: hardening"**. Every item there is part of this brief unless it is marked accepted.
- handoff §4.4, §5 decisions 5, 8 and 10, and **§7 (acceptance checks)**
- build plan §5 Phase 6
- `docs/decision-log.md`, especially D-07, D-10, D-21, D-30, D-34, D-41 to D-44

## Deliver

- Changes in `app/` and `crates/loudnorm-core/` (both are in scope), plus `xtask/` if needed for fixtures
- `crates/loudnorm-core/src/log.rs` (or `app/src/log.rs`; decide and justify)
- **`tests/acceptance/`** (or `crates/loudnorm-core/tests/acceptance*.rs`): automated §7 checks using the real engine
- `.github/workflows/ci.yml` and `app-build.yml`: run the acceptance tests and the packaged launch check on all three OSes. You may use **up to 3 `app-build.yml` runs**.
- **`docs/ACCEPTANCE.md`:** the §7 table, with one row per check and per OS, and the evidence for each (a test name, a CI run link, or "owner hand check pending")

## Requirements

1. **Notifications (§3 step 6).** When a batch finishes and the window is not focused, send an OS notification through GPUI's built-in API (D-12), such as "Loudnorm: 4 of 5 done, 1 failed".
   - Respect the *Notify when batch completes* setting.
   - Suppress it after `EngineBroken` (D-41).
   - On macOS, request authorization at a sensible moment and handle refusal quietly. The spike saw "Notifications are not allowed for this application" on the first try.
   - Keep the Windows AppUserModelID consistent with the installer shortcut (D-11).
2. **Launch check (§4.4 "engine missing or broken").** It replaces the plain `-version` check and must:
   - check the binary's format magic (ELF, Mach-O or PE) **and** its SHA-256 against the pinned value compiled into the app. Embed the lock's hashes for the build target at build time. On macOS, note that ad-hoc or real signing changes the hash: verify the hash before signing in packaging, and at runtime fall back to format check plus encode on macOS if needed. Document this.
   - never run a non-executable or garbage file through a shell. Fix the ENOEXEC `/bin/sh` fallback in the core spawner.
   - run a tiny real encode, for example a 1 s lavfi sine through `volume` to `-f null`, with a 5 s timeout, off the UI thread.

   On failure, show the existing engine-error view.
3. **Local log (decision 10):**
   - **Where:** `tracing` with a size-capped rotating file in the app data dir (for example 2 × 1 MB).
   - **What:** app version, OS and arch, engine version, renderer, every failure (the kind, message and full `detail`), engine-broken events and journal-sweep results.
   - **Privacy:** never log file *contents*. Paths are fine; the log is local only.
   - **Settings:** a "Show log" link in Settings opens the log folder.
4. **Close and quit hardening:** quits that bypass the prompt (macOS Dock quit, logout) and GPUI's 200 ms quit timeout. Make sure `queue.close()` really completes, or at least that partial files and orphans are handled by the journal on the next launch. Prove it with a test.
5. **Stress pass.** These are the §7 items, each automated where possible:
   - **40 files** keep the window responsive. Measure frame or event-loop latency during a 40-file batch on Linux; the UI must never block for more than about 100 ms. The summary must be correct.
   - **A several-hours-long file** shows believable progress and cancels quickly. Generate a 3-hour file, show that progress moves and is monotonic, and that cancel completes in under 1 s with no partial file.
   - **Names** with spaces, non-Latin characters and punctuation work end to end, on all three OSes.
   - **An empty or corrupt file** fails with a plain message without stopping the batch.
   - **A read-only output folder** is reported before any processing starts.
   - **The same file dropped twice** is queued once.
   - **Reveal** selects the exact output file. Linux is automated, as in P5; macOS and Windows go in the owner checklist.
   - **Settings** survive a restart, and deleting the settings file restores the defaults.
   - **A force-quit mid-batch** leaves no partial files, and the next launch is clean. Do it with the real app on Linux (`kill -9`), and with the core in CI on macOS and Windows (re-exec plus kill).
   - **Dropping one file with default settings** produces a correct copy next to the original, with the original untouched.
6. **Every other BACKLOG P6 item:** fix it, or record why not with a proposed decision-log entry. That includes:
   - the X11 completion gaps and the residual drop gap
   - tolerating tail-only decode errors in overwrite-original mode
   - Vorbis `-q:a 10`
   - the `limited_by_peak` epsilon
   - the spawner `catch_unwind` orphan
   - the macOS orphan window
   - dedupe edge cases
   - sync IO on the UI thread
   - packaged-engine processing in CI
   - documenting the decode-error gaps

## Gate (run all of these yourself)

```
cargo xtask fetch-engine
CI=true cargo nextest run --workspace        # including the acceptance tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses advisories bans sources
cargo build --release -p loudnorm-app
```

Plus all of the following:
- **CI:** green on all three OSes, with the acceptance tests running against the pinned engine on each.
- **`app-build.yml`:** green, with the packaged launch check (format, hash and encode) passing on every OS.
- **The real app on Linux:** the §7 checks run with Wayland as the primary and X11 as the fallback, using real Thunar drags. That includes the 40-file drop with long non-Latin names (X11 too), the 3-hour file, and the force-quit.
- **`docs/ACCEPTANCE.md`:** complete. Every §7 row has evidence for each OS, or is marked as an owner hand check with clear steps.
