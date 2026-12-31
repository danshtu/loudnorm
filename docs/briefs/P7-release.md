# Brief P7: Release pipeline

**Profile:** Opus 5.5 · **Branch:** `phase-7-release` · **Starts after:** P6 merged · **Last phase**

## Goal

One tagged release produces installable builds for all three platforms from an automated pipeline (handoff §5 decision 11), as a **draft, unpublished** GitHub release. Builds stay **unsigned** until the owner sets up paid signing (D-10). **Never publish a release:** that is the owner's step (handoff §9).

Read:
- `docs/briefs/README.md` (rules)
- **`docs/briefs/BACKLOG.md` → "P7: release"**, which is part of this brief
- handoff §5 decisions 1 and 11, §6 Phase 7, §7 and §9
- build plan §5 Phase 7
- `docs/decision-log.md`: D-10, D-11, D-12, D-22 to D-26, D-44, D-45
- the existing `.github/workflows/app-build.yml` (reuse it; don't duplicate its packaging logic) and `docs/ACCEPTANCE.md`

## Deliver

- **`.github/workflows/release.yml`**
  - **Trigger:** a push of a `v*` tag. Also `workflow_dispatch` with a `dry_run` input, which builds and uploads artifacts only and creates no release.
  - **Version check:** the tag must equal the app crate's version (`v0.1.0` ↔ `0.1.0`), or the run fails.
  - **For each OS:** `cargo xtask fetch-engine` and `verify-engine` for each target triple, then build and package. Share steps with `app-build.yml` through a reusable workflow or composite action rather than copying them.
  - **macOS:** build **arm64 and x86_64** `.dmg` files. A universal `.dmg` is also fine if simpler; justify the choice. The engine already exists for both triples.
  - **Windows:** NSIS `.exe`.
  - **Linux:** `.deb` and `.AppImage`.
  - **Smoke test:** run the launch check (format, hash where applicable, test encode) and the packaged-engine acceptance subset from P6 on each package before upload.
  - **Release step:** create a **draft** GitHub release named after the tag. Attach all packages, a `SHA256SUMS` covering every asset, and the engine source bundle (see below), with release notes generated from a template (`.github/release-notes.md`). The notes must cover what Loudnorm is, the unsigned-install workarounds (D-10), the known limitations from the decision log, and the licences. `prerelease: true` while the version is `0.x`. **Never `draft: false`.**
  - **Permissions:** `contents: write` only on the release job; read-only everywhere else.
- **Engine source availability (D-26):** the release must carry, or link to an asset of the same release containing, the exact corresponding engine sources: the 5 tarballs, `build-ffmpeg.sh`, `engine.lock.toml` and the `LICENSES/` folder. Update `engine/LICENSES/SOURCE-OFFER.md` to say the sources are attached to every Loudnorm release. That covers the repo going public later. While the repo is private, note in the release notes that the sources are available to recipients on request from the owner.
- **Backlog P7 items, all in scope:**
  - pin the AppImage tooling (linuxdeploy and its plugin) by version and checksum
  - pin every third-party GitHub Action to a commit SHA, across all workflows, with a version comment
  - make the Windows engine build reproducible (`-Wl,--no-insert-timestamp`, `SOURCE_DATE_EPOCH`). **Don't rebuild or republish the engine in this phase**; change the script, and note that it applies to the next engine revision.
  - the `engine/LICENSES/README.md` wording nits
  - a documented place for post-signing hashes (D-45), for when signing exists
- **`docs/RELEASING.md`:** how to cut a release, step by step:
  1. bump the version
  2. tag
  3. let CI produce the draft
  4. the owner verifies the draft on clean machines
  5. the owner publishes

  Also explain how signing slots in later (Apple Developer ID plus notarization, and Azure Trusted Signing or an OV certificate), with the exact secrets the workflow would need. Leave the signing steps in the workflow present but **disabled unless those secrets exist**.
- **`app/INSTALL-CHECK.md`:** the owner's clean-machine checklist (handoff Phase 7 gate: "A machine with no developer tools installs and runs each build"). Install each package on a fresh macOS, Windows 11 VM and Linux machine (Ubuntu and Fedora for the AppImage). Steps: launch, run one-file acceptance (§7 row 1), uninstall. Fold in the still-pending owner hand checks from `app/CHECKLIST.md` steps 15–21, so the owner does one combined session.

## Gate (run all of these yourself)

```
CI=true cargo nextest run --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses advisories bans sources
actionlint .github/workflows/*.yml     # install it locally (no sudo needed: download the release binary)
```

Plus all of the following:
- **One `release.yml` run with `dry_run=true`**, green on all OSes, with every package and `SHA256SUMS` in the artifacts.
- **One real tag run on a throwaway tag `v0.0.0-rc.1`.** Temporarily allow that version through the version check, or set the crate version on a test commit; explain which. It must produce a **draft prerelease** with all assets. Verify the draft with `gh release view`. **Then delete the draft release and the tag**, so nothing is left behind. Report the asset list and sizes.
- **At most 3 release-workflow runs in total.** macOS minutes bill at 10×.
- `docs/RELEASING.md` and `app/INSTALL-CHECK.md` are written.

**Permissions for the throwaway run:** you may create and delete **only** the `v0.0.0-rc.1` tag and its draft release. Don't create any other tags or releases, don't publish anything, and don't touch the `engine-ffmpeg-*` releases.
