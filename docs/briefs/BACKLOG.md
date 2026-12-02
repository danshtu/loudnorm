# Backlog: accepted follow-ups

Non-blocking findings from reviews, each assigned to a later phase. The lead copies each item into that phase's brief. When an item is done, remove it here and point to the PR that did it.

## P7: release
- **Owner hand checks pending** on macOS and Windows: `app/CHECKLIST.md` (P5 steps, plus P6 steps 15–21: Reveal, real drags, responsiveness, notification and macOS permission, Dock quit, read-only folder). The P7 clean-machine install gate covers part of this.
- **Pin the AppImage tooling** (linuxdeploy and its plugin). An upstream change broke run 1 of P6's app-build.
- Record post-signing engine hashes, once signing exists (D-10, D-45).
- `SOURCE-OFFER.md` must point at a public location for the corresponding sources (D-26).
- Pin third-party GitHub Actions to commit SHAs (S review), and consider immutable releases or a protected environment for engine publish (E review).
- Signing changes macOS binary hashes, so verify the engine before signing and record the post-signing hashes (E review).
- The Windows engine build isn't bit-reproducible (PE timestamps). Use `-Wl,--no-insert-timestamp` / `SOURCE_DATE_EPOCH` (E re-review).
- Wording nits in `engine/LICENSES/README.md` (libgcc_eh over-declared, mingw-w64 runtime under-described) (E re-review).
