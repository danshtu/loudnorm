# Backlog: accepted follow-ups

Non-blocking findings from reviews, each assigned to a later phase. The lead copies each item into that phase's brief. When an item is done, remove it here and point to the PR that did it.

## P5: interface
- Launch sequence: `instance::acquire` → `InstanceLock::recover` → build the engine `.with_spawn_observer(journal)` → `Queue::with_config(QueueConfig { journal: Some(journal), workers: default_workers() })`. On `InstanceError::Io`, log it and run with `journal: None`. On `AlreadyRunning`, focus the existing window or show a message. Create the queue inside the adapter's tokio runtime, and `close()` it before the runtime ends. (P4)
- The overwrite-original warning must follow D-35.
- Use `Settings::sanitized()` in `update_settings` (D-16).

## P6: hardening
- **Launch check must prove the engine really works** (P5 review): `self_check` passed with an AppImage-rewritten ffmpeg that crashed when processing, and a garbage `ffmpeg` file was run through the ENOEXEC `/bin/sh` fallback, leaving a stray file in the working directory. Verify the binary format (ELF, Mach-O or PE magic) and/or the pinned hash before spawning, and run a tiny real encode (lavfi sine → null) at launch.
- **Sync IO on the UI thread** at startup (`SettingsStore::load`) and exit (autosave flush). Fine on local disks; move it off the thread if cheap. (P5 review)
- **Quits that bypass the close prompt:** macOS Dock quit and logout skip it, and GPUI's 200 ms quit timeout may cut `queue.close()` short. (P5)
- Suppress the "batch complete" notification after `EngineBroken` (D-41). `BatchFinished` can still fire right after `EngineBroken` when nothing is waiting. (P4 re-review)
- Dedupe edge cases: macOS/Windows case-folding treats two distinct files on a case-sensitive volume as duplicates, and on Linux case-insensitive mounts two spellings of one file queue twice. `add` canonicalizes under the state lock, so a hung network mount stalls events. (P4 review)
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
