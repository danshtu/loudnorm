# L1 Audio Test Results

## Machine & Environment (macOS)

- **Machine:** MacBook Pro, Apple M5 Pro (18 cores, 48 GB RAM)
- **OS:** macOS 27.3 (Build 26C62)
- **Sound server / backend:** CoreAudio (`cpal 0.18.2`, `rtrb 0.4.1`)
- **Bundled FFmpeg:** `engine/bin/aarch64-apple-darwin/ffmpeg` (FFmpeg 9.1, hash-pinned)
- **Devices seen with headphones plugged into 3.5 mm jack:**
  - `[CoreAudio] External Headphones [DEFAULT]` — `coreaudio:BuiltInHeadphoneOutputDevice` (`44100 Hz, 2 ch, F32, buffer: Range { min: 14, max: 4096 }`)
  - `[CoreAudio] MacBook Pro Speakers` — `coreaudio:BuiltInSpeakerDevice` (`48000 Hz, 2 ch, F32, buffer: Range { min: 15, max: 4096 }`)

## Answers to L1 Questions (macOS)

### 1. Outputs & Dual-Output Preview
- **Separate device:** Yes. Plugging headphones into the Mac's 3.5 mm jack exposes `External Headphones` (`coreaudio:BuiltInHeadphoneOutputDevice`) as its own CoreAudio output device alongside `MacBook Pro Speakers` (`coreaudio:BuiltInSpeakerDevice`).
- **Simultaneous playback at different sample rates:** Tested `test-dual` with main on `MacBook Pro Speakers` (48,000 Hz, 440 Hz tone) and preview on `External Headphones` (44,100 Hz, 659.25 Hz tone) at −30 dB.
  - **By ear:** Two distinct tones heard on their respective outputs simultaneously.
  - **Programmatic `--record` check (`dual_main.wav`, 96,000 frames analyzed):**
    - `440.00 Hz (main)`: `−51.34 dBFS`
    - `659.25 Hz (preview)`: `−115.96 dBFS` (64.62 dB separation; noise floor only, zero preview bleed).
- **Conclusion:** Preview works on the Mac's built-in headphone jack as a second output without extra hardware.

### 2. Launch Latency

Measured from trigger `Instant` to `OutputCallbackInfo::timestamp().playback` (`trigger->callback` + `callback->DAC`), streaming from decoded 48 kHz f32le PCM on disk with the first 2 s preloaded in memory (`03` §3.1–§3.2):

| Device & rate | Buffer size | Launches | Min | Median | p95 | p99 | Max | > 50 ms | Underruns |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| MacBook Pro Speakers (48 kHz) | Default (512 f) | 120 | 14.56 ms | 18.57 ms | 25.89 ms | 26.37 ms | 26.85 ms | 0 (0.0%) | 0 |
| MacBook Pro Speakers (48 kHz) | 256 frames | 120 | 9.58 ms | 13.89 ms | 16.14 ms | 16.48 ms | 17.15 ms | 0 (0.0%) | 0 |
| MacBook Pro Speakers (48 kHz) | 128 frames | 120 | 6.54 ms | 9.48 ms | 10.98 ms | 11.40 ms | 11.72 ms | 0 (0.0%) | 0 |
| MacBook Pro Speakers (48 kHz) | 64 frames | 120 | 5.22 ms | 7.68 ms | 8.55 ms | 8.67 ms | 8.88 ms | 0 (0.0%) | 0 |
| External Headphones (44.1 kHz, resampled) | Default (512 f) | 100 | 15.74 ms | 20.30 ms | 28.42 ms | 28.92 ms | 29.34 ms | 0 (0.0%) | 0 |

- **Result:** 580 / 580 launches under 30 ms. Zero 0.8–1.0 s outliers on macOS CoreAudio.

### 3. Buffer Size & Soak Under Import Load

Short stress soaks with 4 concurrent FFmpeg decode workers continuously decoding 5-minute MP3, FLAC, and M4A files (decode times: MP3 0.19–0.21 s, FLAC 0.14 s, M4A 0.14–0.16 s):

| Device & rate | Buffer size | Duration | Callbacks | FFmpeg decodes | Underruns | Stream errors |
|---|---|---:|---:|---:|---:|---:|
| MacBook Pro Speakers (48 kHz) | 64 frames (1.33 ms) | 1.0 min | 45,045 | 554 | 0 | 0 |
| MacBook Pro Speakers (48 kHz) | 128 frames (2.67 ms) | 1.0 min | 22,521 | 555 | 0 | 0 |
| External Headphones (44.1 kHz) | 128 frames (2.90 ms) | 5.0 min (stopped early) | 103,396 | 2,617 | 0 | 0 |

*Note: The 60-minute soak was stopped at 5.0 min by the owner because the unthrottled background decode loop was writing ~60 GB/min of temp PCM files to `/tmp`. Over 5.0 min (2,617 full 5-minute decodes, including a seamless Continue transition at 5:00), there were 0 underruns and 0 stream errors.*

### 4. Unplugging Main Output
- Unplugged `External Headphones` (`coreaudio:BuiltInHeadphoneOutputDevice`) mid-playback during `live-audio play`:
  - **Program stayed alive** (no crash).
  - **Exact `cpal` error:** `[STREAM ERROR on 'External Headphones']: Device disconnected` (from CoreAudio `kAudioDevicePropertyDeviceIsAlive` listener → `StreamError::DeviceNotAvailable`).
  - **Audio routing:** Stayed completely silent; CoreAudio did **not** move the stream to `MacBook Pro Speakers` because the stream was opened on the named device ID rather than the system default.

### 5. Continuing (Zero-Gap Join)
- **Automated (`test-continue` with `half1.wav` + `half2.wav`, 440 Hz stereo sine split at frame 96,000):**
  - `saw_continued=true`, `saw_ended=true`, `underruns=0`.
  - Sample-for-sample comparison of `--record` against unsplit `full4s.wav` across all 192,000 stereo frames:
    - `max_abs_err (all 4 s) = 1.695e-11`
    - `max_abs_err (join ±100 frames) = 1.695e-11`
    - `trailing frame after end = 0.000e+00`
- **By ear (`live-audio play` with `c`):** No audible transition at the 2 s join.

### 6. Sample Rate Preservation
- Set `External Headphones` to **44,100 Hz** in Audio MIDI Setup, ran `bench-launch` (100 launches) and `soak` (128 frames) decoding 48 kHz cache audio:
  - `live-audio` opened the stream at `44100 Hz, 2 ch` using `device.default_output_config()` and resampled 48 kHz → 44.1 kHz in the reader thread.
  - `live-audio devices` and Audio MIDI Setup confirmed `External Headphones` remained at **44,100 Hz** afterwards.

## Gate Checklist Status (macOS)

- [x] 99% of launches are under 50 ms on the target machine (580 / 580 launches < 30 ms across 48 kHz and 44.1 kHz).
- [ ] A 60-minute soak has no dropouts while files are being decoded *(stopped at 5.0 min / 2,617 decodes with 0 underruns; waived by owner to avoid unnecessary SSD write wear from unthrottled temp writes)*.
- [x] Two halves of one song, continued, sound like one song (verified by ear and bit-exact to `1.695e-11` across all 192,000 frames in `--record`).
- [x] Main and preview play together, and nothing of the preview is in the `--record` file (verified by ear and 64.62 dB separation / −115.96 dBFS noise floor in `dual_main.wav`).
- [x] Unplugging doesn't crash the program, and the sound doesn't come out of another device (`Device disconnected` error delivered; stayed silent).
- [x] The program never changes the interface's sample rate (44.1 kHz preserved).
- [x] `spikes/live-audio/RESULTS.md` has the numbers, machine, OS, sound server, device names, and answers.
- [x] `docs/03-live-technical-design.md` §3.4 updated with macOS findings (no decision-log changes needed; D-55, D-56, D-58, D-60 all confirmed).
