# Loudnorm Live: build plan

The order of work, and what proves each step. Product: `02`. Design: `03`. Look: `04`. The working rules in `docs/briefs/README.md` still apply, except that for Live phases `02` to `05` take the place of the old handoff spec (`00`).

**Order of platforms** (owner, 2026-12-24): build and test on a **Mac first**, then check on Linux. This replaces the Linux-first order of the day before.

## 1. Set up the computer

### Mac

1. **Apple's command line tools:** `xcode-select --install`. The full Xcode shouldn't be needed, because `gpui-kit` 1.0.0 turns on GPUI's `runtime_shaders`. If a build ever stops at `xcrun metal`, that is the setting to look at.
2. **Rust:** install `rustup`. The version in `rust-toolchain.toml` then installs itself. Also `cargo install cargo-nextest --version 0.9.152 --locked`.
3. **The engine:** install the GitHub CLI (`brew install gh`), run `gh auth login`, then `cargo xtask fetch-engine`.
4. **Check it works:** `cargo nextest run`, then `cargo run -p loudnorm-app` to see the current app.
5. **Preview:** headphones in the Mac's own jack should count as the second output. L1 checks that.

### Linux

1. **Rust, the engine and the check:** as on the Mac.
2. **System packages**, Debian or Ubuntu:

   ```
   sudo apt install pkg-config libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev \
     libfreetype-dev libfontconfig-dev libasound2-dev
   # only for trying the PipeWire backend in L1:
   sudo apt install libpipewire-0.3-dev libclang-dev
   ```

   Fedora (names not tested): `pkgconf-pkg-config libxkbcommon-devel libxkbcommon-x11-devel libxcb-devel freetype-devel fontconfig-devel alsa-lib-devel`, plus `pipewire-devel clang-devel`.
3. **Preview, optional:** the Linux machine has one stereo output. Any second one will do, such as a USB headset. Without one, make virtual outputs and record them:

   ```
   pactl load-module module-null-sink sink_name=main_out sink_properties=device.description=MainOut
   pactl load-module module-null-sink sink_name=cue_out  sink_properties=device.description=CueOut
   parec -d main_out.monitor --file-format=wav main.wav
   ```

   These prove that sound goes to the right place. They say nothing about real launch times.

## 2. Phases

Each phase ends with a gate: checks that must pass before the next one that depends on it starts.

| Phase | Builds | Gate, on the Mac | Later, on Linux |
|---|---|---|---|
| **L1. Audio test** | A small throwaway program that plays two outputs. [Brief](briefs/L1-audio-test.md) | Launch under 50 ms, 1 hour with no dropout during imports, no gap between continuing songs, unplugging handled | Same program: pick the backend |
| **L2. Import** | Decode, measure, waveform, cache. [Brief](briefs/L2-import.md) | A 5-minute MP3 is ready in under 5 s; loudness within 0.1 LU of FFmpeg | CI covers it |
| **L3. Player** | Voices, fades, jumps, continuing, limiter, meter. Preview comes last | Every row of `03` §3.2 without a click; ten tracks within ±1 LU; no allocation in a callback; sounds right by ear | Listen once |
| **L4. Sets** | Set folders: save, open, duplicate, copy or leave in place, open from disk | Survives `kill -9` during a save; a set moved to a machine without the originals opens ready; copies are clones; Finder shows a set as one file | CI covers it |
| **L5. Rules** | `session.rs`: what every key and button does | All twelve rules in `03` §6 hold over random sequences | CI covers it |
| **L6. Window** | The GPUI app from `04`, joined to L2–L5 | The brief's §9 list by hand | The same list, on Wayland, then X11 (held keys) |
| **L7. Hardening** | Every failure in `03` and `04`, long runs, low disk space | A 3-hour session with imports, set changes and an unplugged output | The same |
| **L8. Release** | **Live takes the batch app's place:** the old `app` is deleted, `app-live` becomes `app`, and the existing pipeline packages it for three systems | The `.dmg` installs and plays on a clean Mac | `.deb` and AppImage |

**What an agent can't check alone:** how it sounds, pulling out a cable, plugging in headphones, and how the window feels. It should do everything else first, then ask the owner for these in one go. Test sounds go out at low volume, in case the interface feeds a live system.

**What can run side by side:** L2, L4 and L5 don't need L1's answer or each other. L3 needs L1. L6 needs all of L2–L5.

**Preview never holds up the rest.** Neither known machine needs it: both have one stereo interface. It is built last in L3 and L6, and its checks run on virtual outputs. The Mac's headphone jack is the place to try it for real.

**Why L1 comes first:** it's the only part that could force a different design. Everything else is ordinary work.

**Run L1's program on the Linux machine before L6.** It takes about 15 minutes, and the Linux backend is still undecided.

## 3. Branches and CI

- Live work goes on branches from `dev` and merges back after its gate, as before. Until these documents are merged into `dev`, branch from the branch that has them.
- `master` is the default branch but holds only the first commit. Never start from it.
- The Mac and Windows CI jobs run only on pull requests.
- The old app keeps building and passing its tests until L8, because `app-live` borrows from it and nothing else can export files yet. `app-live` isn't added to the release pipeline until then.
- **L8 deletes only the batch app's window code.** `loudnorm-core` keeps the export pipeline and its tests, for the converter in v1.1. Before deleting, tag the last commit that has the old app.
- **CI additions:** `libasound2-dev` in the Linux jobs, starting with the first phase that adds `cpal` to the workspace (L3). CI machines have no sound card, so tests use the recording output (`03` §9).
- L1's program lives in `spikes/`, which the workspace already excludes.

## 4. First commit

A small one, so L2, L4 and L5 can start together: the empty `loudnorm-live` crate with the shared types (`TrackId`, `Track`, `Loudness`, `Color`, `SetDocument`, `Command`, `PlayerEvent`, `Intent`, `Effect`), its `deny.toml` entry, and nothing else.

## 5. Owner's answers

No product question is waiting on the owner (§6 lists what a public release still needs). New questions go here, each with a default.

**Answered on 2026-12-23** (brief §10, decisions 9–13): the app is called Loudnorm Live; exporting normalized files waits for v1.1; Live replaces the batch app; a launched song starts at full level, with a setting to fade in; playback stops at the end of a song unless it's marked Continue; one stereo output on both machines, and no preview without a second one; QWERTY.

**Not known yet:** which Linux distribution and desktop the owner's machine runs. The L1 run there records it.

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
