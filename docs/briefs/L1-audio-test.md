# Brief L1: Audio test program

**Branch:** `live-1-audio-test` · **Starts after:** nothing · **Blocks:** L3

## Goal

Find out whether Loudnorm Live's audio design works on real hardware, starting on a Mac. This is a **throwaway program**: its result is numbers and a decision, not code to keep.

Read `docs/03-live-technical-design.md` §1, §3 and §10 first.

## Build

`spikes/live-audio/`, a command-line program outside the workspace. Rust, `cpal =0.18.2`, `rtrb`. No GPUI.

```
live-audio devices                                 # every output, for every backend
live-audio play --main <id> [--preview <id>] [--record out.wav] a.mp3 b.mp3 c.mp3
live-audio soak --main <id> --minutes 60 --import <folder>
```

- **`play`:** decodes the files with the bundled FFmpeg (`03` §4.1), then: `1`–`9` launches on main with a 2 s crossfade, `c` marks the playing one to continue into the next file, `p` previews the last one on the second output if there is one, space pauses, `s` stops, `q` quits.
- **`--record`:** also saves exactly what the main callback handed to the sound card, so joins and leaks can be checked by a program and not only by ear.
- Starts at −30 dB unless told otherwise. The interface may be connected to a live system.
- **`soak`:** plays for the given time while decoding everything in the folder over and over, and counts dropouts.
- Audio comes from a decoded file through a reader thread and a ring buffer, as in `03` §3.1 and §3.2. Without that, the timing proves nothing.
- Every launch logs the time from key press to the moment the sound card plays the first sample (`OutputCallbackInfo::timestamp`).

## Answer these

1. **Which outputs are there?** With headphones in the Mac's jack, does `devices` list them as an output of their own? Can they play while the USB-C interface plays something else? That decides whether preview works without buying anything.
2. **Launch time.** Record at least 100 launches: median, 99th percentile and worst. The cloud test had single launches of 0.8–1.0 s. If those show up on real hardware, find the cause.
3. **Buffer size.** The smallest that survives the soak.
4. **Unplugging** the main output while it plays: which error arrives, how quickly, and **does the system move the sound to the computer's own speakers?** If it does, find how to detect or prevent that.
5. **Continuing.** Cut one song into two files and play them with `c`. The join must not be audible. In a `--record` file there must be no missing or extra samples.
6. **Sample rate.** Set the interface to 44.1 kHz and run the program. The interface must still be at 44.1 kHz afterwards.

## Gate

- [ ] 99% of launches are under 50 ms on the target machine, and any slower one is explained.
- [ ] A 60-minute soak has no dropouts while files are being decoded.
- [ ] Two halves of one song, continued, sound like one song.
- [ ] Main and preview play together, and nothing of the preview is in the `--record` file. On the Mac, the second output is headphones in its own jack.
- [ ] Unplugging doesn't crash the program, and the sound doesn't come out of another device.
- [ ] The program never changes the interface's sample rate.
- [ ] `spikes/live-audio/RESULTS.md` has the numbers, machine, distro, sound server and device names, plus the answers above.
- [ ] `03` §3.4 is updated with what was found, and any changed decision is in `docs/decision-log.md`.

Unplugging, plugging in headphones and listening need a person. Do everything else first, then ask for those together.

## Then, on Linux

Run the same program and answer the same questions, plus this one. It doesn't block L3 on the Mac, but it must be done before L6 is checked on Linux.

- **Which Linux backend?** Try `pulseaudio`, `pipewire` and ALSA on the target machine. The one to pick lists outputs by the names people know, can open two at once, and doesn't stop the app from starting where a library is missing. In the cloud test, `pulseaudio` failed to open a stream on PulseAudio 16.1 ("Invalid argument"). Check whether it works on PipeWire; if not, find out why. Put the choice in the decision log and `03` §3.4.

## Not in this phase

Loudness, waveforms, sets, windows, Windows support, and clean code.
