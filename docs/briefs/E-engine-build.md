# Brief E: Pinned minimal LGPL FFmpeg build

**Profile:** Opus 5.5 · **Branch:** `track-e-engine-build` · **Starts after:** S is merged · **Runs alongside:** P1, SP · **Blocks:** P2

## Goal

Satisfy handoff §5 decision 1: the engine ships inside the app, has an exact pinned version, is identical on every machine, and has a licence that fits distribution. Produce `ffmpeg` and `ffprobe` for every target, built by us from pinned sources, plus tooling that fetches and verifies them.

Read: `docs/briefs/README.md` (rules), handoff §5.1, build plan §1 (gate table), §4 (engine details), and decision-log D-02 and D-03.

## Deliver (only these paths)

- **`engine/build-ffmpeg.sh`:** one script, all targets. It takes `--target <triple>` and builds FFmpeg **and its external libs** (lame, opus, libogg, libvorbis) from pinned source tarballs. The external libs are linked **statically into the executables**, so the binaries have no dependency beyond OS system libs.
  - **Configure flags:**
    - `--disable-everything --disable-autodetect --disable-network --disable-doc --disable-ffplay --enable-ffprobe --enable-small --disable-debug`, plus explicit enables
    - **Never** `--enable-gpl`, `--enable-version3` (unless a lib forces it; report it if so), or `--enable-nonfree`
  - **Enable list:**
    - **Protocols:** file, pipe
    - **Demuxers:** wav, aiff, flac, mp3, mov, aac, ogg, asf
    - **Muxers:** wav, aiff, flac, mp3, ipod, mp4, adts, ogg, opus, asf, null
    - **Decoders:** pcm_* (s16/s24/s32/f32/f64, le and be), flac, alac, aac, mp3, mp3float, vorbis, opus, wmav1, wmav2
    - **Encoders:** pcm_s16le, pcm_s24le, pcm_s32le, pcm_f32le, pcm_s16be, pcm_s24be, flac, alac, aac, libmp3lame, libopus, libvorbis, wmav2
    - **Parsers:** aac, flac, mpegaudio, opus, vorbis
    - **Filters:** loudnorm, aresample, aformat, anull, abuffer, abuffersink, volume, and `sine`, `anoisesrc`, `atrim`, `apad`, `amix` (these last ones are for test fixtures)
    - **Input device:** lavfi
    - **Other:** swresample
  - **Linux:** the binaries must run on Ubuntu 22.04+ and current Fedora. A fully static musl build is preferred; justify your choice.
  - **Windows:** cross-compile x86_64 with mingw-w64 on a **Linux** runner. Linux minutes cost 1×, Windows 2×.
  - **macOS:** aarch64 and x86_64, both built in **one** macOS job (cross-compile x86_64 with `-arch x86_64`). Minimum target `-mmacosx-version-min=11.0`.
- **`engine/engine.lock.toml`:**
  - the FFmpeg version (latest stable release at time of work) with its tarball URL and SHA-256
  - the same for each external lib
  - for each target: artifact asset names and the SHA-256 of `ffmpeg` and `ffprobe`

  Targets: `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin`. These are the keys the app uses, even if a binary is built with musl or mingw.
- **`.github/workflows/engine.yml`:**
  - **Triggers:** `workflow_dispatch` with a `targets` input, plus push to a branch when `engine/**` changes, but **Linux and Windows only** on push.
  - Uploads binaries to a GitHub **prerelease** tagged `engine-ffmpeg-<version>-r<n>`. It must never be marked latest.
  - **Smoke-verifies each binary on a native runner:**
    - Linux binaries on ubuntu
    - the Windows binary on windows-latest
    - the arm64 mac binary on macos-latest
    - the x86_64 mac binary under Rosetta on the same runner
- **`engine/LICENSES/`:** the LGPL-2.1 text; notices for lame (LGPL), opus, libogg, and libvorbis (BSD); and `SOURCE-OFFER.md`, which says where the exact corresponding sources and the build script are.
- **`xtask`:** implement `fetch-engine` and `verify-engine`. Replace the stubs, and keep `gen-fixtures` as a stub.
  - **`fetch-engine [--target <triple>]`** (default: host). Downloads the assets with `gh release download` (the repo is private, so `gh` handles auth locally and in CI). Verifies SHA-256 against the lock and **fails hard on mismatch**. Installs to `engine/bin/<triple>/ffmpeg[.exe]` and `ffprobe[.exe]`.
  - **`verify-engine [--target]`** checks:
    - hashes match
    - `-version` matches the pinned version
    - `-buildconf` contains none of `--enable-gpl` / `--enable-nonfree`
    - `-filters` lists loudnorm
    - `-encoders` lists every required encoder
    - the dynamic deps are system-only (`ldd` / `otool -L` / `objdump -p` where available)
    - a smoke run: generate a 10 s −20 dBFS sine with lavfi, measure it with loudnorm `print_format=json`, and parse `input_i` successfully

    It prints `LOUDNORM_FFMPEG=…` and `LOUDNORM_FFPROBE=…` lines for test use.

    xtask deps are limited to: `sha2`, `toml`, `serde`, `serde_json`, `hex`.
- **`.gitignore`:** add `/engine/bin/`, and remove the now-stale `/app/src-tauri/binaries/` comment and line. The UI phase decides how sidecars get bundled.

## Budget (private repo: macOS minutes bill at 10×, Windows at 2×)

- Iterate on Linux first, including the mingw Windows build.
- Run the macOS job **at most 3 times in total**, and only once the Linux and Windows builds pass.
- Report the total Actions minutes your runs used, per OS.
- If you need system packages locally (nasm, pkgconf, and so on via `sudo pacman`), stop and report the exact list. Local builds are optional; CI is the source of truth.

## Gate (run all of these yourself)

```
cargo xtask fetch-engine && cargo xtask verify-engine      # on this Linux machine
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses advisories bans
```

Plus all of the following:
- an `engine.yml` run is green on all 4 targets, including the native smoke verification; link it in your report
- the prerelease exists, and its assets' SHA-256 values match the lock file
- the CI for the draft PR is green

Report the size of each binary, and the FFmpeg and lib versions chosen.
