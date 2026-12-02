# Engine licences

Loudnorm ships two separate executables, `ffmpeg` and `ffprobe`, built by
[`engine/build-ffmpeg.sh`](../build-ffmpeg.sh) from the upstream source
tarballs. No source file is patched. The script makes two build-system
adjustments: it removes `-force_cpusubtype_ALL` from libvorbis's generated
`configure` script with `sed` (Apple's linker rejects it), and it replaces
LAME's outdated `config.guess`/`config.sub` with libogg's. The app runs the
executables as child processes and does not link them.

The executables are licensed under the **GNU Lesser General Public License,
version 2.1 or later**. They are configured without `--enable-gpl`,
`--enable-version3` or `--enable-nonfree`, and `ffmpeg -L` reports LGPL 2.1.

## Statically linked into every target

| Component | Version | Licence | Text in this folder |
|---|---|---|---|
| FFmpeg (libavcodec, libavformat, libavfilter, libavdevice, libavutil, libswresample, fftools) | 9.1 | LGPL-2.1-or-later | `LGPL-2.1.txt` |
| LAME (libmp3lame) | 3.100 | LGPL-2.0-or-later | `lame-COPYING.txt`, `lame-LICENSE.txt` |
| Opus (libopus) | 1.6.1 | BSD-3-Clause | `opus-COPYING.txt` |
| libogg | 1.3.6 | BSD-3-Clause | `libogg-COPYING.txt` |
| libvorbis (libvorbis, libvorbisenc) | 1.3.7 | BSD-3-Clause | `libvorbis-COPYING.txt` |

## Toolchain runtimes, by target

| Target | Component | Version | Licence | Text in this folder |
|---|---|---|---|---|
| `x86_64-unknown-linux-gnu` | musl libc (fully static build) | 1.2.6 (Alpine 3.24 `musl` 1.2.6-r3) | MIT | `musl-COPYRIGHT.txt` |
| `x86_64-unknown-linux-gnu` | libgcc (GCC 15.2.0 compiler support routines) | 15.2.0 (Alpine `libgcc` 15.2.0-r5) | GPL-3.0-or-later WITH GCC-exception-3.1 | `GCC-RUNTIME-LIBRARY-EXCEPTION.txt`, `GPL-3.0.txt` |
| `x86_64-pc-windows-msvc` | MinGW-w64 runtime: the CRT startup code, `libmingw32`, `libmingwex` (the C99 maths, formatted I/O and string functions that `msvcrt.dll` lacks, compiled into the executables) and the import libraries for the system DLLs | 13.0.0 (Ubuntu 26.04 `mingw-w64-x86-64-dev` 13.0.0-2ubuntu1) | ZPL-2.1, public domain and others, listed in the notice | `mingw-w64-runtime.txt` |
| `x86_64-pc-windows-msvc` | libgcc (GCC 13 mingw-w64, `win32` thread model) | 13.2.0 (`gcc-mingw-w64-x86-64-win32` 13.2.0-6ubuntu1+26.1) | GPL-3.0-or-later WITH GCC-exception-3.1 | `GCC-RUNTIME-LIBRARY-EXCEPTION.txt`, `GPL-3.0.txt` |
| `*-apple-darwin` | none statically linked. The binaries link only `/usr/lib/libSystem.B.dylib` and the system CoreFoundation, CoreVideo and CoreMedia frameworks | | | |

The Windows binaries use FFmpeg's native Win32 threads (`HAVE_W32THREADS`).
winpthreads is **not** linked: the `win32` thread model of GCC does not need it,
and the import table holds only `KERNEL32`, `msvcrt`, `bcrypt` and `SHELL32`.
They link against the system `msvcrt.dll`, so no C runtime is bundled.

Under the GCC Runtime Library Exception, binaries that include libgcc can be
distributed under any terms. Its text and the GPL it refers to are included
here for completeness.

The package versions above are those of release `engine-ffmpeg-9.1-r2`; each
release records its own in `buildinfo-<triple>.txt`.

Exact versions, download URLs and SHA-256 hashes of every source tarball are in
[`engine/engine.lock.toml`](../engine.lock.toml). Where to get the exact
corresponding sources is described in [`SOURCE-OFFER.md`](SOURCE-OFFER.md).

This product uses LAME, the MP3 encoder (<https://lame.sourceforge.io>).

This whole folder must be shipped with the app bundle next to the engine
binaries.
