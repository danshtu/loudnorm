# Backlog: accepted follow-ups

Non-blocking findings from reviews, each assigned to a later phase. The lead copies each item into that phase's brief. When an item is done, remove it here and point to the PR that did it.

## P4: queue
- Call `PipelineCtx::protect_inputs` for every queued input, and `release_batch` when a batch is cleared (D-38). Without this, sequential `a.wav` + `a_normalized.wav` under Overwrite still destroys the second original (P3 review).
- Single-instance lock, held before `journal::sweep` (P3 review: a second instance's sweep kills the first one's engine children).

## P6: hardening
- **Overwrite-original is over-cautious on healthy files.** A single decoder error at the end of a file counts as damage. MP3 with trailing zero padding, trailing text or a Lyrics3 tag, and FLAC with trailing zeros or an appended ID3v1 tag, can never be overwritten in place. It fails safe. Tolerate errors confined to the tail. (P3 re-review)
- **Decode-error detection gaps the engine can't close:** WMA with corrupted middle bytes and MP3 truncated mid-frame report no errors. Document this in the overwrite warning or the help text. (P3 re-review)
- **Vorbis q10 sources** can come out slightly under the source bitrate, because they exceed libvorbis's bitrate-mode maximum (374k → 371k). Use `-q:a 10` in that case. (P3 re-review)
- **Reservation key edge case:** a kept output is recorded under its pre-rename resolved path. With a symlink already at the output name and conflict = Overwrite, two same-named jobs collide. This is contrived. (P3 re-review)
- **macOS orphan window:** a force-quit between ffmpeg starting and its PID being journaled could leave an orphan. (P3)
- **Spawner `catch_unwind`** keeps the spawner alive, but the ffmpeg started for the failed call is left untracked. This needs a caller bug to trigger. (P2 re-review)
- **`limited_by_peak` uses an exact float comparison:** about 0.004% of plans are flagged limited even though the target is reached, so the UI hint could show with no shortfall. Use an epsilon. (P2 re-review)
- 5.1 AAC with mostly silent channels can come out at a lower measured bitrate than the source. Accepted. (P3)

## P7: release
- `SOURCE-OFFER.md` must point at a public location for the corresponding sources (D-26).
- Pin third-party GitHub Actions to commit SHAs (S review), and consider immutable releases or a protected environment for engine publish (E review).
- Signing changes macOS binary hashes, so verify the engine before signing and record the post-signing hashes (E review).
- The Windows engine build isn't bit-reproducible (PE timestamps). Use `-Wl,--no-insert-timestamp` / `SOURCE_DATE_EPOCH` (E re-review).
- Wording nits in `engine/LICENSES/README.md` (libgcc_eh over-declared, mingw-w64 runtime under-described) (E re-review).
