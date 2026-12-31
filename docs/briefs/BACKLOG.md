# Backlog: accepted follow-ups

Non-blocking findings from reviews, each assigned to a later phase. The lead copies each item into that phase's brief. When an item is done, remove it here and point to the PR that did it.

## Before the first public release (owner + lead)
- **Licence for Loudnorm's own code.** The owner is choosing; the lead recommends MIT OR Apache-2.0. Then replace the placeholder (D-14) in `Cargo.toml`, `deny.toml`, the README and the release notes.
- **Repo settings (owner):** a `v*` tag ruleset, and a required reviewer on the `release` environment (`docs/RELEASING.md`). Also turn on the free secret scanning, push protection and Dependabot alerts (currently off).
- **Owner clean-machine session:** `app/INSTALL-CHECK.md` (the handoff Phase 7 gate, plus the pending macOS/Windows hand checks from `app/CHECKLIST.md`).
- **Licence-notice gaps (P7 final review, small):** `siphasher` `COPYING` (Rust Project Developers, Frank Denis) isn't reproduced; the `accesskit*` crates contain Chromium-derived code with a BSD notice in their upstream `LICENSE.chromium`, which needs a hand-written block; `parking` `LICENSE-THIRD-PARTY`, `AUTHORS` files and regex-syntax `LICENSE-UNICODE` aren't reproduced.
- **AAC/WMA patent question** (D-26), owner's call.
- **Signing**, when wanted: the Apple Developer ID plus notarization, and Azure Trusted Signing or an OV certificate (D-10, D-50; secrets listed in `docs/RELEASING.md`).
