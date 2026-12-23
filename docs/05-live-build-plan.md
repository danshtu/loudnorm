# Loudnorm Live: build plan

The order of work, what proves each step, and what can be done on Linux before a Mac is needed. Product: `02`. Design: `03`. Look: `04`. The working rules in `docs/briefs/README.md` still apply, except that for Live phases `02` to `05` take the place of the old handoff spec (`00`).

**Order of platforms** (owner, 2026-12-23): build and test on **Linux first**, then on a Mac. The Mac is still the main platform for the product.

## 1. Set up the Linux machine

1. **Rust:** the version in `rust-toolchain.toml` installs itself through `rustup`. Also `cargo install cargo-nextest --version 0.9.152 --locked`.
2. **System packages**, Debian or Ubuntu:

   ```
   sudo apt install pkg-config libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev \
     libfreetype-dev libfontconfig-dev libasound2-dev
   # only for trying the PipeWire backend in L1:
   sudo apt install libpipewire-0.3-dev libclang-dev
   ```

   Fedora (names not tested): `pkgconf-pkg-config libxkbcommon-devel libxkbcommon-x11-devel libxcb-devel freetype-devel fontconfig-devel alsa-lib-devel`, plus `pipewire-devel clang-devel`.
3. **The engine:** `gh auth login`, then `cargo xtask fetch-engine`.
4. **Check it works:** `cargo nextest run`, then `cargo run -p loudnorm-app` to see the current app.
5. **Preview, optional:** the Linux machine has one stereo output, so preview can't be heard there. Any second output will do, such as the computer's own headphone socket or a USB headset. Without one, make virtual outputs and record them:

   ```
   pactl load-module module-null-sink sink_name=main_out sink_properties=device.description=MainOut
   pactl load-module module-null-sink sink_name=cue_out  sink_properties=device.description=CueOut
   parec -d main_out.monitor --file-format=wav main.wav
   ```

   These prove that sound goes to the right place. They say nothing about real launch times.

## 2. Phases

Each phase ends with a gate: checks that must pass before the next one that depends on it starts.

| Phase | Builds | Gate, on Linux | Needs a Mac? |
|---|---|---|---|
| **L1. Audio test** | A small throwaway program that plays two outputs. Picks the Linux backend. [Brief](briefs/L1-audio-test.md) | Launch under 50 ms, 1 hour with no dropout during imports, no gap between continuing songs, unplugging handled | Run the same program once, soon |
| **L2. Import** | Decode, measure, waveform, cache. [Brief](briefs/L2-import.md) | A 5-minute MP3 is ready in under 5 s; loudness within 0.1 LU of FFmpeg | No |
| **L3. Player** | Voices, fades, jumps, continuing, limiter, meter. Preview comes last | Every row of `03` §3.2 without a click; ten tracks within ±1 LU; no allocation in a callback | Check by ear |
| **L4. Sets** | Set folders: save, open, duplicate, copy or leave in place, open from disk | Survives `kill -9` during a save; a set moved to a machine without the originals opens ready | File clones; one-file look |
| **L5. Rules** | `session.rs`: what every key and button does | All twelve rules in `03` §6 hold over random sequences | No |
| **L6. Window** | The GPUI app from `04`, joined to L2–L5 | The brief's §9 list by hand on Wayland, then X11 | Yes: feel, fonts, keys |
| **L7. Hardening** | Every failure in `03` and `04`, long runs, low disk space | A 3-hour session with imports, set changes and an unplugged output | Yes: the whole §9 list |
| **L8. Release** | **Live takes the batch app's place:** the old `app` is deleted, `app-live` becomes `app`, and the existing pipeline packages it for three systems | `.deb` and AppImage install and play on a clean machine | Yes: `.dmg` |

**What can run side by side:** L2, L4 and L5 don't need L1's answer or each other. L3 needs L1. L6 needs all of L2–L5.

**Preview never holds up the rest.** Neither known machine needs it: both have one stereo interface. It is built last in L3 and L6, and its checks run on virtual outputs. The Mac mini's headphone jack is the place to try it for real.

**Why L1 comes first:** it's the only part that could force a different design. Everything else is ordinary work.

**Run L1's program on the Mac mini early**, even though the rest waits. It takes about 15 minutes, and macOS audio is the largest thing we haven't tested. Finding a problem there after L6 would be expensive.

## 3. Branches and CI

- Live work goes on branches from `dev` and merges back after its gate, as before.
- The old app keeps building and passing its tests until L8, because `app-live` borrows from it and nothing else can export files yet. `app-live` isn't added to the release pipeline until then.
- **L8 deletes only the batch app's window code.** `loudnorm-core` keeps the export pipeline and its tests, for the converter in v1.1. Before deleting, tag the last commit that has the old app.
- **CI additions:** `libasound2-dev` in the Linux jobs, starting with the first phase that adds `cpal` to the workspace (L3). CI machines have no sound card, so tests use the recording output (`03` §9).
- L1's program lives in `spikes/`, which the workspace already excludes.

## 4. First commit

A small one, so L2, L4 and L5 can start together: the empty `loudnorm-live` crate with the shared types (`TrackId`, `Track`, `Loudness`, `Color`, `SetDocument`, `Command`, `PlayerEvent`, `Intent`, `Effect`), its `deny.toml` entry, and nothing else.

## 5. Questions for the owner

Work can start without these answers. Each has a default that will be used until then.

| # | Question | Default | Needed by |
|---|---|---|---|
| 1 | What is the app **called** once it replaces the batch app: "Loudnorm Live" or just "Loudnorm"? | "Loudnorm Live". It is also the name of the sets folder in Music, so changing it later means moving people's sets | L4 |
| 2 | Can the first release go out **without exporting normalized files**? The batch app does that today, and Live gets it in v1.1 | Yes. Exporting is first in line after v1 | L8 |

**Answered on 2026-12-23** (brief §10, decisions 9–11): Live replaces the batch app; a launched song starts at full level, with a setting to fade in; playback stops at the end of a song unless it's marked Continue; one stereo output on both machines, and no preview without a second one; QWERTY.

**Not known yet:** which Linux distribution and desktop the development machine runs. L1's report records it.

**Small choices already made; say so if any is wrong:**

- Preview is leveled like the main output, and its volume is set on the headphones or in the system.
- New pads get colours in turn.
- Continue follows the order of the set, not what is lined up as Next, and has no crossfade.
- Main and preview are always two different devices. Two channel pairs on one interface come later.
- Decoded audio may use up to 10 GB of disk, oldest removed first.
- Peak ceiling is fixed at −1.0 dBTP.
- The grid is always 6 pads wide.

## 6. Still open from the old backlog

Before any public release: the licence for Loudnorm's own code, paid signing accounts, and the AAC/WMA patent question. See `docs/briefs/BACKLOG.md`.
