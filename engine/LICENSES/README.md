# Engine licences

Loudnorm ships two separate executables, `ffmpeg` and `ffprobe`, built from
unmodified upstream sources by [`engine/build-ffmpeg.sh`](../build-ffmpeg.sh).
The app runs them as child processes and does not link them.

The executables are licensed under the **GNU Lesser General Public License,
version 2.1 or later**. They are configured without `--enable-gpl`,
`--enable-version3` or `--enable-nonfree`, and `ffmpeg -L` reports LGPL 2.1.

They statically contain the following libraries:

| Component | Version | Licence | Text in this folder |
|---|---|---|---|
| FFmpeg (libavcodec, libavformat, libavfilter, libavdevice, libavutil, libswresample, fftools) | 9.1 | LGPL-2.1-or-later | `LGPL-2.1.txt` |
| LAME (libmp3lame) | 3.100 | LGPL-2.0-or-later | `lame-COPYING.txt`, `lame-LICENSE.txt` |
| Opus (libopus) | 1.6.1 | BSD-3-Clause | `opus-COPYING.txt` |
| libogg | 1.3.6 | BSD-3-Clause | `libogg-COPYING.txt` |
| libvorbis (libvorbis, libvorbisenc) | 1.3.7 | BSD-3-Clause | `libvorbis-COPYING.txt` |

Exact versions, download URLs and SHA-256 hashes of every source tarball are in
[`engine/engine.lock.toml`](../engine.lock.toml). Where to get the exact
corresponding sources is described in [`SOURCE-OFFER.md`](SOURCE-OFFER.md).

This product uses LAME, the MP3 encoder (<https://lame.sourceforge.io>).

This whole folder must be shipped with the app bundle next to the engine
binaries.
