<!--
Release notes template. release.yml fills it in for every draft release and
drops this comment. Placeholders: {{VERSION}} (app version, no "v"),
{{ENGINE_TAG}} and {{ENGINE_VERSION}} (from engine/engine.lock.toml),
{{SOURCES}} (the engine source bundle's file name), {{SHA}} (the tagged
commit) and {{RUN_URL}} (the workflow run). Any placeholder left unfilled
fails the run. Edit the draft by hand before publishing if this release
needs more (docs/RELEASING.md).
-->
**Loudnorm** makes audio files a consistent loudness. Drop files on its window and it saves a normalized copy of each one next to the original, at −14 LUFS with a −1 dBTP true-peak ceiling unless you change that in Settings. It measures every file first (EBU R128, FFmpeg's `loudnorm` filter), then applies one linear gain, so the sound isn't compressed or limited. Originals are never changed unless you turn that on. It runs on Windows, macOS and Linux and needs nothing else installed: the audio engine, a minimal LGPL build of FFmpeg {{ENGINE_VERSION}}, is inside the app.

Supported files: WAV, AIFF, FLAC, MP3, M4A/AAC, Ogg Vorbis, Opus and WMA. Files shorter than 0.4 seconds (too short to measure) and completely silent files fail with a plain message; the rest of the batch goes on.

## Downloads

| System | File |
|---|---|
| macOS 13 or later, Apple silicon (M1 and newer) | `Loudnorm-{{VERSION}}-macos-arm64.dmg` |
| macOS 13 or later, Intel | `Loudnorm-{{VERSION}}-macos-x86_64.dmg` |
| Windows 11, 64-bit | `Loudnorm-{{VERSION}}-windows-x64-setup.exe` |
| Linux x86_64, Debian or Ubuntu | `Loudnorm-{{VERSION}}-linux-amd64.deb` |
| Linux x86_64, any other distribution | `Loudnorm-{{VERSION}}-linux-x86_64.AppImage` |

To check a download, put it next to `SHA256SUMS` and run `sha256sum --ignore-missing -c SHA256SUMS` (Linux), `shasum -a 256 --ignore-missing -c SHA256SUMS` (macOS) or `Get-FileHash <file>` (Windows PowerShell, then compare by eye).

## Installing: these builds are not signed yet

The app is not yet signed with a paid Apple or Microsoft certificate, so both systems warn before the first launch. This is expected for this build.

**macOS.** Open the `.dmg` and drag **Loudnorm** to **Applications**. The app is only ad-hoc signed and not notarized, so macOS blocks the first launch. Either run this once in Terminal:

```sh
xattr -dr com.apple.quarantine /Applications/Loudnorm.app
```

or open the app once, then go to **System Settings → Privacy & Security** and click **Open Anyway** (on macOS 14 and earlier you can also right-click the app and choose **Open**).

**Windows.** Run the setup file. SmartScreen says "Windows protected your PC": click **More info**, then **Run anyway**. Loudnorm installs for your user only (no administrator prompt) into `%LOCALAPPDATA%\Loudnorm` and adds a Start-menu entry. Uninstall it from **Settings → Apps**.

**Linux.**
- `.deb`: `sudo apt install ./Loudnorm-{{VERSION}}-linux-amd64.deb`, then start **Loudnorm** from the app menu or run `loudnorm`. Remove it with `sudo apt remove loudnorm`.
- `.AppImage`: `chmod +x Loudnorm-{{VERSION}}-linux-x86_64.AppImage` and run it. If your system has no FUSE support, run it with `--appimage-extract-and-run`.
- Wayland is the main target; X11 works as a fallback. A GPU driver with Vulkan or EGL is needed (any desktop has one; software rendering also works).

## Known limitations

- **Unsigned builds** (above). Signed and notarized builds come when the owner sets up signing.
- **Peaks can stop a file short of the target.** Loudnorm never compresses or limits. If reaching the target would push the true peak over the ceiling, the file is raised only as far as the ceiling allows, so it ends up quieter than the target. The row shows the real result.
- **Lossy files (MP3, AAC, Opus, WMA).** The "after" loudness is an estimate, marked as such, unless the file comes close to the peak ceiling: those files, and every Ogg Vorbis file, are measured after encoding and corrected once. Lossy copies are encoded at 96 kbps per channel or more (at most 192 kbps; for WMA 80 and 160 kbps), so a low-bitrate original gets a larger copy, never a worse one.
- **Only the first audio stream is kept.** Embedded cover art is not copied, and ReplayGain and R128 gain tags are removed because they describe the old loudness. Other tags are copied.
- **"Replace the original"** (off by default) replaces each original with a re-encoded copy. Cover art, WAV `bext`/`cue`/`smpl` chunks, MP3 ratings and similar data can be lost, and ID3 2.3 tags become 2.4. A file with decoding errors is refused, except when its header states its length (MP3 with a Xing/Info header, FLAC, WAV, AIFF, M4A) and the whole of that length decoded; the copy is then cut to that length. Known gaps: damage in the last half second or so may go unnoticed; a header that understates the length by less than half a second, with junk after it, can cut up to that much audio; and damage the engine cannot detect (some cuts in Ogg, Opus and WMA files) is not caught.
- **macOS: after a force quit**, the audio engine can keep running until Loudnorm is started again, which then stops it and removes the partial file.
- **Linux X11:** dropping a very large number of files at once (around a thousand long names) is not supported. Wayland has no such limit.
- 64-bit only: no 32-bit Windows, and no ARM build for Windows or Linux.

## Licences

- **Loudnorm's own code:** licence to be added.
- **The Rust standard library and crates** the app is built from are under permissive licences (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, CC0-1.0, 0BSD), and a few crates under the Mozilla Public License 2.0, a file-level copyleft licence; those are used unmodified, and the notices file links to their exact source on crates.io. All notices are in `THIRD-PARTY-LICENSES.txt`, attached here and inside every package next to the `LICENSES` folder.
- **The audio engine** (`ffmpeg` and `ffprobe`) is FFmpeg {{ENGINE_VERSION}}, licensed under the **GNU LGPL 2.1 or later**. It contains LAME (LGPL 2.0 or later) and Opus, libogg and libvorbis (BSD 3-clause). The engine runs as separate programs that you can replace. The full licence texts are inside every package, in the `LICENSES` folder next to the engine (`Loudnorm.app/Contents/Resources/LICENSES` on macOS, `%LOCALAPPDATA%\Loudnorm\LICENSES` on Windows, `/usr/lib/loudnorm/LICENSES` for the `.deb`, and `usr/lib/loudnorm/LICENSES` inside the AppImage, which `--appimage-extract` unpacks).
- **Engine source code.** The complete corresponding source of the engine is attached to this release as `{{SOURCES}}`: the five upstream source tarballs, the build script and lock file that built these exact binaries (engine release `{{ENGINE_TAG}}`), and the licence texts. The same files are in the public Loudnorm repository (`engine/`) and attached to its engine release `{{ENGINE_TAG}}`; on request, the source is also provided for at least three years after this version was last distributed.

## Build

Built from commit `{{SHA}}` by {{RUN_URL}}, which installed and launched every package and ran the acceptance tests against its bundled engine before attaching it. `engine-sha256.txt` lists the SHA-256 of the engine inside each package; `SHA256SUMS` covers every other file attached here.
