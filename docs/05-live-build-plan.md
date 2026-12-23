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
5. **A second output for preview:** a USB headset or interface. Without one, make virtual outputs and record them:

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
| **L1. Audio test** | A small throwaway program that plays two outputs. Picks the Linux backend. [Brief](briefs/L1-audio-test.md) | Launch under 50 ms, 1 hour with no dropout during imports, unplugging handled | Run the same program once, soon |
| **L2. Import** | Decode, measure, waveform, cache. [Brief](briefs/L2-import.md) | A 5-minute MP3 is ready in under 5 s; loudness within 0.1 LU of FFmpeg | No |
| **L3. Player** | Voices, fades, jumps, limiter, meter, both outputs | Every row of `03` §3.2 without a click; ten tracks within ±1 LU; no allocation in a callback | Check by ear |
| **L4. Sets** | Set folders: save, open, duplicate, copy or leave in place, open from disk | Survives `kill -9` during a save; a set moved to a machine without the originals opens ready | File clones; one-file look |
| **L5. Rules** | `session.rs`: what every key and button does | All eight rules in `03` §6 hold over random sequences | No |
| **L6. Window** | The GPUI app from `04`, joined to L2–L5 | The brief's §9 list by hand on Wayland, then X11 | Yes: feel, fonts, keys |
| **L7. Hardening** | Every failure in `03` and `04`, long runs, low disk space | A 3-hour session with imports, set changes and an unplugged output | Yes: the whole §9 list |
| **L8. Release** | Packages for three systems, on the existing pipeline | `.deb` and AppImage install and play on a clean machine | Yes: `.dmg` |

**What can run side by side:** L2, L4 and L5 don't need L1's answer or each other. L3 needs L1. L6 needs all of L2–L5.

**Why L1 comes first:** it's the only part that could force a different design. Everything else is ordinary work.

**Run L1's program on a Mac early**, even though the rest waits. It takes about 15 minutes, and macOS audio is the largest thing we haven't tested. Finding a problem there after L6 would be expensive.

## 3. Branches and CI

- Live work goes on branches from `dev` and merges back after its gate, as before.
- The old app keeps building and passing its tests throughout. `app-live` isn't added to the release pipeline until L8.
- **CI additions:** `libasound2-dev` in the Linux jobs, starting with the first phase that adds `cpal` to the workspace (L3). CI machines have no sound card, so tests use the recording output (`03` §9).
- L1's program lives in `spikes/`, which the workspace already excludes.

## 4. First commit

A small one, so L2, L4 and L5 can start together: the empty `loudnorm-live` crate with the shared types (`TrackId`, `Track`, `Loudness`, `Color`, `SetDocument`, `Command`, `PlayerEvent`, `Intent`, `Effect`), its `deny.toml` entry, and nothing else.

## 5. Questions for the owner

Work can start without these answers. Each has a default that will be used until then.

| # | Question | Default | Affects |
|---|---|---|---|
| 1 | Does Live **replace** the batch app, or ship **beside** it? | Beside it for now, as its own app called "Loudnorm Live". Decide before L8 | Names, icon, app ID, L8 |
| 2 | When a song is launched over another, does the new one start at **full level at once**, or **fade in**? | Full level at once, so its first beat isn't lost; only the old song fades | L3 |
| 3 | When a song ends, should the app **stop**, or **start Next** by itself? | Stop. Next stays lined up | L5 |
| 4 | Which Linux and desktop, and which audio outputs does that machine have? | Ubuntu, Wayland, PipeWire, two outputs | L1 |
| 5 | Which keyboard layouts are used in the booth? | QWERTY, plus non-Latin layouts | L6 |

**Small choices already made; say so if any is wrong:**

- Preview is leveled like the main output, and its volume is set on the headphones or in the system.
- New pads get colours in turn.
- Decoded audio may use up to 10 GB of disk, oldest removed first.
- Peak ceiling is fixed at −1.0 dBTP.
- The grid is always 6 pads wide.

## 6. Still open from the old backlog

Before any public release: the licence for Loudnorm's own code, paid signing accounts, and the AAC/WMA patent question. See `docs/briefs/BACKLOG.md`.
