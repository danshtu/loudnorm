# Brief L2: Import

**Branch:** `live-2-import` · **Starts after:** the first commit (`05` §4) · **Blocks:** L6

## Goal

Turn any supported audio file into something Live can play and draw: decoded audio in the cache, its loudness, and its waveform. In one pass, in the background, without a window.

Read `docs/03-live-technical-design.md` §1, §3.1 and §4, and `docs/decision-log.md` D-27, D-28, D-30, D-31 and D-46.

## Deliver

**In `loudnorm-core`** (additions only; the batch app must not change):
- `Engine::decode`: runs the command in `03` §4.1 and hands over its stdout as it arrives. It uses the same spawning, cancelling, journal and error handling as `measure`. Give it a default body, so existing test engines still compile.
- `SpawnKind::Decode`.

**In `loudnorm-live`:**
- `analysis.rs`: reads the stream once and feeds the cache file, the meter (`ebur128`) and the waveform.
- `pcm_cache.rs`: find, write, delete the oldest, protect what is in use, rebuild.
- `waveform.rs`: the data in `03` §4.2, with a versioned file format.
- `import.rs`: the queue. Cancel one, report progress, slow down while playing.

```rust
pub struct Analysis {
    pub sha256: Sha256, pub frames: u64,
    pub integrated_lufs: f64, pub true_peak_dbtp: f64,
    pub damaged: bool,
}
pub enum ImportEvent {
    Progress { track: TrackId, fraction: Option<f32> },   // None: length unknown
    Ready { track: TrackId, analysis: Analysis },
    Failed { track: TrackId, reason: ImportError },
}
```

## Watch out for

- The WAV header on a pipe has the size `0xFFFFFFFF` and extra chunks before `data`. Walk the chunks; never assume 44 bytes.
- Measure the **48 kHz stereo signal**, not the source. A mono file's true peak is 3 dB lower once played in stereo.
- `ebur128` reports true peak as a linear value per channel. Take the louder one and convert it to dB.
- Silence measures as −∞. That is the "silent" error, not a gain of +∞.
- FFmpeg can finish successfully on a damaged file. Read its errors, as `measure` does (D-46).
- The reader must keep up with FFmpeg without holding the whole file in memory. Peak memory must not grow with file length.

## Gate

- [ ] A 5-minute MP3 goes from file to ready in **under 5 s** on the target machine, with an empty cache.
- [ ] The same file again takes under 0.5 s, from the cache.
- [ ] On fixtures in every supported format, loudness is within **0.1 LU** and true peak within **0.1 dB** of FFmpeg's `loudnorm`, measured on the same 48 kHz stereo signal.
- [ ] Mono, 5.1, 44.1, 96 kHz and 8 kHz files come out with the right length, to within 50 ms.
- [ ] A 3-hour file imports with memory use under 200 MB.
- [ ] Unreadable, empty, silent, too short, cut-off and non-audio files each give their own error. None crashes, and none leaves a file in the cache.
- [ ] Cancelling stops FFmpeg within 1 s and leaves nothing behind. So does `kill -9`, after the next launch.
- [ ] A full disk gives a clear error and an unchanged cache.
- [ ] The cache stays under its limit and never deletes a protected entry.
- [ ] Every existing test still passes, and the batch app behaves as before.

## Not in this phase

Playing sound, set folders, and drawing.
