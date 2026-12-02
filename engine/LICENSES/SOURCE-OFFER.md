# Source code for the bundled FFmpeg engine

The `ffmpeg` and `ffprobe` executables shipped with Loudnorm are covered by the
GNU Lesser General Public License, version 2.1 or later (see `LGPL-2.1.txt`).
They also contain LAME (LGPL-2.0-or-later) and Opus, libogg and libvorbis
(BSD-3-Clause). You are entitled to the complete corresponding source code,
and to modify it and rebuild the executables.

## What the corresponding source is

1. The upstream source tarballs, byte-for-byte as published upstream and
   pinned by SHA-256 in `engine/engine.lock.toml`:

   | Component | Tarball | SHA-256 |
   |---|---|---|
   | FFmpeg 9.1 | `ffmpeg-9.1.tar.xz` | `1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433` |
   | LAME 3.100 | `lame-3.100.tar.gz` | `ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e` |
   | libogg 1.3.6 | `libogg-1.3.6.tar.xz` | `5c8253428e181840cd20d41f3ca16557a9cc04bad4a3d04cce84808677fa1061` |
   | libvorbis 1.3.7 | `libvorbis-1.3.7.tar.xz` | `b33cc4934322bcbf6efcbacf49e3ca01aadbea4114ec9589d1b1e9d20f72954b` |
   | Opus 1.6.1 | `opus-1.6.1.tar.gz` | `6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1` |

2. The build script `engine/build-ffmpeg.sh`, which holds every configure flag
   and makes the only two changes to the unpacked trees, both in the build
   system rather than in any C source. The copy that built a given engine is
   the one attached to that engine's release (below); the repository's copy
   can be newer.
   - libvorbis: `sed` deletes `-force_cpusubtype_ALL` from the generated
     `configure` script. This runs on every target, but the flag is only used
     on macOS, where Apple's current linker rejects it.
   - LAME: its 2015 `config.guess`/`config.sub` are replaced with the newer
     copies from the libogg tarball, so current host triples are recognised.

The toolchain runtimes linked into the binaries (musl libc and libgcc on Linux,
the MinGW-w64 runtime and libgcc on Windows) are under permissive licences or
the GCC Runtime Library Exception and carry no source obligation; see
`README.md`. They come from the digest-pinned Alpine 3.24 image (Linux, named in the
build script) and Ubuntu's `mingw-w64` packages (Windows); the exact package
versions are recorded in each release's `buildinfo-<triple>.txt`.

## Where to get it

- **With every Loudnorm release.** Each Loudnorm release (a GitHub release
  tagged `v<version>`) has the source attached next to the installers, as
  `Loudnorm-<version>-engine-sources.tar`. It holds the five source tarballs
  above, the `build-ffmpeg.sh` and `engine.lock.toml` that built that
  release's engine, the engine release's `buildinfo-<triple>.txt` and
  `SHA256SUMS` files, and this `LICENSES` folder. Before attaching it, the
  release workflow checks the tarballs against the SHA-256 values in
  `engine/engine.lock.toml`, every downloaded file against the engine
  release's `SHA256SUMS`, and the binary hashes in that `SHA256SUMS` against
  the ones the lock pins (so the sources belong to the shipped binaries).
- **Engine releases.** Every engine build is also published as a GitHub
  prerelease tagged `engine-ffmpeg-<version>-r<n>` (the tag is `release_tag`
  in `engine/engine.lock.toml`). Besides the binaries, that release carries
  the same five tarballs, `build-ffmpeg.sh`, `engine.lock.toml`, the
  `buildinfo-<triple>.txt` files and a `SHA256SUMS` file.
- **Upstream.** The tarballs are also available from their original URLs,
  listed in `engine/engine.lock.toml`; check them against the SHA-256 values.
- **On request.** While the Loudnorm repository is private, its releases are
  only visible to the people it is shared with; anyone who received Loudnorm
  can ask the owner for the source. For at least three years after we last
  distribute a given Loudnorm version, we will provide the same corresponding
  source on request, for no more than the cost of physically providing it.
  Contact: the owner of the Loudnorm project (the person who gave you the
  app), or its issue tracker once the repository is public.

## Rebuilding

```sh
engine/build-ffmpeg.sh --target <triple>
```

`<triple>` is one of `x86_64-unknown-linux-gnu` (static musl build in an
Alpine container), `x86_64-pc-windows-msvc` (mingw-w64 cross-build on
Linux), `aarch64-apple-darwin` or `x86_64-apple-darwin` (on macOS). Replace
the executables in the app bundle with your rebuilt ones; the app runs them as
separate processes and does not otherwise depend on them.
