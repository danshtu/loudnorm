# L1 Audio Test Results

## Machine & Environment (macOS)

- **Machine:** MacBook Pro, Apple M5 Pro (18 cores, 48 GB RAM)
- **OS:** macOS 27.3 (Build 26C62)
- **Sound server / backend:** CoreAudio (`cpal 0.18.2`, `rtrb 0.4.1`)
- **Bundled FFmpeg:** `engine/bin/aarch64-apple-darwin/ffmpeg` (FFmpeg 9.1, hash-pinned)
- **Devices seen at automated run (no external interface or headphones attached):**
  - `[CoreAudio] MacBook Pro Speakers [DEFAULT]` — `coreaudio:BuiltInSpeakerDevice` (`48000 Hz, 2 ch, F32, buffer: 15..=4096`)

## Automated Results (MacBook Pro Speakers, −50 dB)

### 1. Outputs & Dual-Output Preview
- **Automated:** Only `coreaudio:BuiltInSpeakerDevice` was attached during the automated run.
- **Pending manual check:** Plug in headphones (3.5 mm jack) and USB-C interface, re-run `live-audio devices`, then run `live-audio test-dual` to confirm simultaneous playback and zero preview bleed in `--record`.

### 2. Launch Latency (120 launches per buffer size, 120 ms interval)

Measured from trigger `Instant` to `OutputCallbackInfo::timestamp().playback` (trigger→callback + callback→DAC), streaming from decoded 48 kHz f32le PCM on disk with the first 2 s preloaded in memory (`03` §3.1–§3.2):

| Buffer size | Launches | Min | Median | p95 | p99 | Max | > 50 ms | Underruns |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Default (512 f) | 120 | 14.56 ms | 18.57 ms | 25.89 ms | 26.37 ms | 26.85 ms | 0 (0.0%) | 0 |
| 256 frames | 120 | 9.58 ms | 13.89 ms | 16.14 ms | 16.48 ms | 17.15 ms | 0 (0.0%) | 0 |
| 128 frames | 120 | 6.54 ms | 9.48 ms | 10.98 ms | 11.40 ms | 11.72 ms | 0 (0.0%) | 0 |
| 64 frames | 120 | 5.22 ms | 7.68 ms | 8.55 ms | 8.67 ms | 8.88 ms | 0 (0.0%) | 0 |

- **Breakdown at default buffer:** `trigger->callback` median 5.65 ms (max 13.94 ms), `callback->DAC` constant 12.92 ms.
- **Breakdown at 128 frames:** `trigger->callback` median 4.56 ms (max 6.80 ms), `callback->DAC` constant 4.92 ms.
- **Result:** 480 / 480 launches under 27 ms. Zero 0.8–1.0 s outliers observed on macOS CoreAudio.

### 3. Buffer Size & Soak Under Import Load

Short stress soaks with 4 concurrent FFmpeg decode workers continuously decoding 5-minute MP3, FLAC, and M4A files (decode times: MP3 0.19–0.20 s, FLAC 0.14 s, M4A 0.14–0.15 s):

| Buffer size | Duration | Callbacks | FFmpeg decodes completed | Underruns | Stream errors |
|---|---:|---:|---:|---:|---:|
| 64 frames (1.33 ms) | 1.0 min | 45,045 | 554 | 0 | 0 |
| 128 frames (2.67 ms) | 1.0 min | 22,521 | 555 | 0 | 0 |

- **Pending manual/full-duration check:** 60-minute soak on the target output device (`live-audio soak --minutes 60`). Recommended default buffer size to test: `128` or `256` frames (or `Default` = 512 frames, which still launches in < 27 ms max).

### 4. Unplugging Main Output
- **Pending manual check:** Unplug USB-C interface mid-playback during `live-audio play`, record the exact `cpal` error message, elapsed time, and confirm macOS does not route audio to the built-in speakers.

### 5. Continuing (Zero-Gap Join)
- **Automated (`test-continue` with `half1.wav` + `half2.wav`, 440 Hz stereo sine split at exactly frame 96,000):**
  - `saw_continued=true`, `saw_ended=true`, `underruns=0`.
  - Sample-for-sample comparison of `--record` against unsplit `full4s.wav` across all 192,000 stereo frames:
    - `max_abs_err (all 4 s) = 1.695e-11`
    - `max_abs_err (join ±100 frames) = 1.695e-11`
    - `trailing frame after end = 0.000e+00`
  - **Result:** Bit-accurate zero-gap join (0 missing, 0 extra, 0 repeated samples).
- **Pending manual check:** Listen by ear to two halves of a real song (or sine tone) with `c`.

### 6. Sample Rate Preservation
- **Automated:** `coreaudio:BuiltInSpeakerDevice` remained at `48000 Hz, 2 ch` before and after all runs. `live-audio` always opens the device using `device.default_output_config()`'s exact current sample rate and channel count, resampling in the reader thread.
- **Pending manual check:** Set the USB-C interface (or speakers) to 44.1 kHz in Audio MIDI Setup, run `live-audio play`, and confirm Audio MIDI Setup still shows 44.1 kHz afterwards.

## Gate Checklist Status (macOS)

- [x] 99% of launches are under 50 ms (100% of 480 launches < 27 ms on MacBook Pro Speakers; re-verify on USB-C interface if desired).
- [ ] A 60-minute soak has no dropouts while files are being decoded (1-min stress soaks at 64 & 128 frames passed with 0 underruns and ~555 decodes/min; full 60-min soak pending).
- [x] Two halves of one song, continued, have 0 missing/extra samples in `--record` (ear check pending).
- [ ] Main and preview play together, and nothing of the preview is in the `--record` file (pending headphones / second output).
- [ ] Unplugging doesn't crash the program, and the sound doesn't come out of another device (pending USB-C interface unplug).
- [ ] The program never changes the interface's sample rate (pending 44.1 kHz check in Audio MIDI Setup).
- [x] `spikes/live-audio/RESULTS.md` created with automated numbers (to be updated after manual checks).
- [ ] `docs/03-live-technical-design.md` §3.4 and `docs/decision-log.md` updated after manual hardware checks complete.
