# Module 1 — Environment & Project Skeleton

**Goal:** A running Fyne window that accepts dropped files and prints their paths.
**Est. time:** 1–2 hours

---

## Concepts you'll learn
- Fyne's app/window lifecycle and CGo build requirements
- Go module layout for a multi-package desktop app
- `fyne.URI` and the `SetOnDropped` callback

---

## Tasks

### 1.1 Install prerequisites
- Go 1.22+ (`go version`)
- A C compiler — Fyne needs CGo:
  - macOS: `xcode-select --install`
  - Windows: MSYS2 + mingw-w64, or TDM-GCC
  - Linux: `gcc`, plus X11/GL dev headers (`libgl1-mesa-dev xorg-dev` on Debian/Ubuntu)
- FFmpeg on PATH **for development only** (`brew install ffmpeg` / `winget install ffmpeg` / apt). Bundling comes in Module 8.

### 1.2 Create the module and skeleton
```
loudnorm/
├── go.mod                 (module github.com/<you>/loudnorm)
├── main.go
├── config/
├── ffmpeg/
├── normalize/
├── queue/
└── ui/
```
Empty packages for now — create each directory with a `doc.go` containing just the package clause so the layout compiles.

### 1.3 Hello window
In `main.go`:
- `app.New()`, `NewWindow("Loudnorm")`, resize to something like 520×420, `ShowAndRun()`.
- Set the window content to a centered `widget.Label`: "Drop audio files here".

Run with `go run .` — first build compiles all of Fyne and takes a few minutes; later builds are fast.

### 1.4 Wire up drop
- Call `w.SetOnDropped(func(pos fyne.Position, uris []fyne.URI) { ... })`.
- For each URI, print `u.Path()` to stdout.
- Test: drop one file, then a multi-select of files. Confirm all paths print.

### 1.5 Commit
Init git, add a `.gitignore` (built binaries, `dist/`), commit as `module 1: skeleton + drop`.

---

## ✅ Checkpoint — do not proceed until:
- [ ] `go run .` opens a window on your OS
- [ ] Dropping multiple files prints every absolute path
- [ ] The repo compiles with all empty packages in place

## 🤔 Instructor questions (answer for yourself, or bring back to me)
1. Why does Fyne require CGo while most Go programs don't?
2. `SetOnDropped` gives you `fyne.URI`, not `string`. What's the difference between `u.Path()` and `u.String()`, and which does ffmpeg need?

## ⚠️ Common pitfalls
- Windows: "gcc not found" → your MinGW bin dir isn't on PATH.
- Linux: build errors mentioning `X11/Xlib.h` → missing `xorg-dev` headers.
- Dropping a *folder* also fires the callback — note the behavior now; you'll handle it in Module 5.
