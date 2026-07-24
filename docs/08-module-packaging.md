# Module 8 — Bundling FFmpeg, Packaging & CI

**Goal:** Tag-driven GitHub Releases with signed/notarized macOS .dmg, Windows .exe, and Linux AppImage — each carrying its own ffmpeg.
**Est. time:** 4–8 hours (mostly macOS signing friction)

---

## Tasks

### 8.1 Bundled ffmpeg layout & resolution
Pin exact static builds (record URLs + checksums in a `scripts/fetch-ffmpeg.sh`):
- Windows/Linux: BtbN GitHub releases (LGPL builds, per PRD §9)
- macOS: evermeet.cx or osxexperts (grab both arm64 and x86_64)

Runtime layout Resolve() should implement (from Module 3.1):
- macOS: `Loudnorm.app/Contents/Resources/ffmpeg` — `os.Executable()` is in `Contents/MacOS/`, so resolve `../Resources/ffmpeg`
- Windows: `ffmpeg.exe` next to the app exe
- Linux (AppImage): `ffmpeg` next to the exe inside the mounted image (`usr/bin/`)

Replace the dev PATH fallback gate now: bundled-first, PATH only under `LOUDNORM_DEV=1`.

### 8.2 Per-platform packaging
**All:** build with `-ldflags "-s -w -X main.version=$TAG"`.

**macOS:**
1. `fyne package -os darwin` per arch (or hand-build the .app skeleton), then `lipo -create` the two binaries into a universal one.
2. Copy ffmpeg into `Contents/Resources/` (universal-lipo the ffmpeg binaries too, or ship per-arch dmgs — universal is nicer).
3. Sign **inner-first**: `codesign` the ffmpeg binary, then the .app, with hardened runtime (`--options runtime`) and your Developer ID Application cert. *Unsigned nested binaries are the #1 notarization failure.*
4. `ditto -c -k` zip → `xcrun notarytool submit --wait` → `xcrun stapler staple` the .app.
5. Wrap in a .dmg (`create-dmg` or `hdiutil`).

**Windows:** `fyne package -os windows` (embeds icon/manifest, sets GUI subsystem so no console window). Zip the exe + ffmpeg.exe together, or build an Inno Setup installer that places both. v1 ships unsigned — document the SmartScreen click-through in the README.

**Linux:** build the binary, then assemble an AppDir (`AppRun`, `.desktop`, icon, binary + ffmpeg in `usr/bin/`) and run `appimagetool`. Also emit a plain `.tar.gz` fallback.

### 8.3 GitHub Actions
One workflow, three jobs on native runners (PRD §10 — no cross-compilation):

```yaml
on:
  push:
    tags: ["v*"]
jobs:
  build-macos:   # runs-on: macos-14
  build-windows: # runs-on: windows-latest
  build-linux:   # runs-on: ubuntu-22.04  (older glibc = wider compat)
  release:       # needs all three; softprops/action-gh-release with artifacts
```

Per-job steps: checkout → setup-go (cache on) → install OS deps (linux: `libgl1-mesa-dev xorg-dev`; windows: mingw via msys2 action) → fetch pinned ffmpeg (cache by checksum) → `go test ./... -short` → build → package → upload-artifact.

macOS secrets: base64-encoded .p12 cert + password, App Store Connect API key for notarytool. Import into a throwaway keychain in the job (the `apple-actions/import-codesign-certs` action handles this).

Sequence your rollout: get the three builds green **unsigned** first; add signing/notarization as a second PR. Debugging both at once is misery.

### 8.4 Release checklist (put this in `RELEASING.md`)
- [ ] `go test ./... -race` green locally
- [ ] Torture list (Module 7.4) spot-checked on at least two OSes
- [ ] Tag `vX.Y.Z` → push → CI green → download all three artifacts
- [ ] Fresh-machine test each artifact (VMs count): first-run banner, drop, normalize, reveal-in-folder
- [ ] macOS artifact: `spctl -a -vv Loudnorm.app` says accepted/notarized

---

## ✅ Checkpoint — you're done when:
- [ ] Pushing a tag produces three installable artifacts with no manual steps
- [ ] A machine that has never seen Go or ffmpeg runs each artifact successfully
- [ ] macOS opens with no Gatekeeper override needed

## 🤔 Instructor questions
1. Why sign the nested ffmpeg binary *before* the .app?
2. Why build Linux on the *oldest* supported Ubuntu runner?
3. What's your story when a user reports a bug in v0.1.0 after v0.2.0 ships — what does the version stamp + log file (Module 7) give you?

---

## 🎓 Course complete
You'll have built: a config layer with atomic persistence, a cancellable subprocess pipeline with typed errors, a race-clean worker pool, a native UI on three OSes, and a signed release pipeline. Every one of these transfers directly to other Go desktop/CLI tools.

**v2 ideas when you want them:** folder-drop recursion, watch folders, per-file target overrides, CLI mode sharing the normalize/queue packages, configurable worker count.
