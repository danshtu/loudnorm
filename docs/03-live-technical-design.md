# Loudnorm Live: technical design

How the product in `02-live-player-brief.md` gets built in this codebase. The brief says **what**; this says **how**. If they disagree, the brief wins, and this file gets fixed. The look is in `04-live-ui-spec.md`, and the order of work is in `05-live-build-plan.md`.

## 1. What was measured first

These were tested on 2026-12-23 with the pinned FFmpeg 9.1 Linux build (hash checked) on a 4-core cloud machine. They decide most of the design.

| Question | Result | What it means |
|---|---|---|
| How long does today's loudness pass take? | **11–13 s** for a 5-minute file | It misses the brief's "playable within 5 s". The `loudnorm` filter can't be the import step (§4). |
| How long does decoding alone take? | **0.5–0.9 s** for the same file (MP3, M4A, FLAC, WAV) | Decoding is cheap. Measure in Rust while decoding. |
| Decode, then measure in Rust (`ebur128`) | **1.8–3.7 s**, while other jobs kept the CPU busy | Fits the 5 s budget. |
| Does Rust agree with FFmpeg? | Loudness within **0.04 LU**, true peak within **0.04 dB**, on MP3, M4A and FLAC | Accurate enough; the gate is ±0.1. |
| Can the bundled FFmpeg output raw PCM? | **No.** There is no `f32le` output format in our build | Ask for WAV on stdout instead (§4.1). No engine rebuild is needed. |
| Is a mono file the same loudness once it plays in stereo? | Loudness is the same, but its peak is **3 dB lower** | Measure the stereo signal that is actually played, not the source file. |
| Can `cpal` drive two outputs at once? | **Yes.** Two tones at different sample rates, each found only on its own output | Preview on a second output works. Tested through ALSA on virtual outputs, not real hardware. |

**Not proven yet:** launch-to-sound time on real hardware, long runs without dropouts, unplugging a device, and anything on macOS. In two test runs the median launch was 9 ms and 33 ms, but the slowest took 1.0 s and 0.8 s, and the cause wasn't found. Phase L1 answers all of these.

## 2. Shape

```
crates/loudnorm-core    exists. Engine process control, settings storage, log, journal, instance lock.
crates/loudnorm-live    NEW. Everything Live does, with no UI types.
app-live                NEW. GPUI binary: views, key handling, menus. No logic of its own.
app                     exists. The batch app. Works until L8, then deleted, and app-live takes its place.
```

**Live replaces the batch app** (owner, 2026-12-23). Until L8 the old one stays, for two reasons: `app-live` takes over working parts of it (§8), and it's the only way to export normalized files until v1.1. `loudnorm-core` and its tests stay for good. It was never released, so no user data has to be moved. The same rule as before applies (D-04): logic never depends on the UI.

```
loudnorm-live/src/
├── analysis.rs    decode + measure + waveform, one pass
├── pcm_cache.rs   decoded audio on disk
├── waveform.rs    the overview data and its file format
├── player/        voices, mixer, limiter, meter, outputs
├── set/           the set folder: read, write, copy, duplicate, open from disk
├── session.rs     the rules: what each key and button does (pure, no IO)
├── settings.rs    Live's own settings file
└── fake.rs        test doubles: an output that records, an engine that lies
```

### Threads

```mermaid
flowchart LR
  UI["UI thread (GPUI)"] -->|Intent| S["Session (pure rules)"]
  S -->|Command| P["Player thread"]
  S -->|jobs| T["tokio: import, sets, autosave"]
  P -->|starts| R["Reader threads, one per voice"]
  R -->|ring buffer| M["Main callback"]
  R -->|ring buffer| C["Preview callback"]
  M -->|atomics: position, meter| UI
  P -->|PlayerEvent| UI
  T -->|SetEvent| UI
```

- **The UI thread never waits** on audio, disk or FFmpeg.
- **The audio callbacks never** allocate, lock, log, read files, or wait. They read ring buffers and atomics only. A test proves the no-allocation rule with a counting allocator.
- FFmpeg runs **only during import and cache rebuilds**. A playing track never depends on a running FFmpeg process.

## 3. Playback

### 3.1 Audio comes from a decoded cache, not from the source file

Import decodes each track once to **48 kHz stereo 32-bit float** and keeps it in a local cache. Playback only reads that file.

- **Why not decode into memory, as the brief first suggested?** An hour of audio is 1.4 GB. A cache has no length limit.
- **Why not decode while playing?** A cache makes jumps exact, needs no FFmpeg process during the show, and means the set's folder is never held open. So a set can be renamed, or its USB stick removed, while a track from it plays.
- **Cost:** 23 MB per minute. A 40-minute service is about 0.9 GB.
- **Location:** the OS cache folder, never inside the set, so sets stay small to copy.
- **Key:** SHA-256 of the source file plus a format version. The same song in three sets is cached once.
- **Limit:** 10 GB (about 7 hours of audio). The least recently used go first, but never tracks of the open set, the playing track, the track it continues into, or the preview.
- **Safe to delete at any time.** A missing entry is rebuilt when its set opens, at about 1–4 s per track, several at once. The pad shows "Preparing…" until then.
- Written to a temp file, then renamed, like every other file here (D-07).

### 3.2 Voices

A **voice** is one track playing from one position: a reader thread, a ring buffer and a gain curve. **Every change of position is a new voice**: launching, jumping, and starting a preview all create one and fade the old one. That gives one code path to get right.

- **Instant start:** the first 2 s of every ready pad in the open set stay in memory (about 0.8 MB each). A launch plays from memory while the reader catches up.
- **Resampling** to the device's rate happens in the reader thread (`rubato`), never in the callback. Main and preview can run at different rates.
- **At most three voices on main.** If a launch arrives during a crossfade, the oldest voice is cut with a 30 ms fade.

| Action | New voice | Old voice |
|---|---|---|
| Launch while something plays | full level at once (5 ms ramp against clicks), or fades in over the crossfade length if that setting is on | fades out over the crossfade length |
| Launch while stopped or paused | full level at once | none; a paused track is dropped |
| Jump (⌥-click, ⌥←/→) | 10 ms fade-in | 10 ms fade-out |
| Fade out | none | fades over the fade-out length, then stops |
| Stop | none | 10 ms fade, then stops |
| Pause / resume | none | 10 ms fade, position kept; fades and crossfades freeze and continue |
| Track ends | none | stops |
| Track ends, marked Continue | the following track, starting on the very next sample at full level | ends |

Starting at full level is the default because it keeps the first beat (owner, 2026-12-23). The fade-in setting only applies when there is a song to crossfade from; from silence, a song always starts at full level.

**Continue has no gap** because the player knows the following track in advance. The session tells it with `SetFollower`, and the mixer switches inside the callback, at the exact sample where the first track ends. The screen doesn't have to react in time. The follower's first 2 s are kept in memory like any pad's, **even when its set is no longer the open one**.

### 3.3 Level

- Gain per track: the existing `plan_gain` (D-27, D-28), from the measurement in §4: `min(house − loudness, ceiling − true peak − 0.1 dB)`. When the peak limits it, the pad shows how much too quiet it is.
- Changing the house level while a track plays ramps over 0.5 s.
- **Overlap guard:** one track alone can never pass the peak ceiling, by the formula above. Two overlapping tracks can. A small look-ahead limiter (2 ms) on the main mix catches that. It does nothing outside overlaps, and a test asserts it.
- Preview uses the same gain, so a track sounds as loud in the headphones as the next one.
- The meter shows peak per channel and short-term loudness, measured after the limiter: what really leaves the app.

### 3.4 Outputs

Library: **`cpal` 0.18.2** (Apache-2.0).

In v1 an output is **a device**, using its first two channels, saved by `cpal`'s stable device ID.

- **Main and preview are always two different devices**, so two streams. The same device can't be chosen for both.
- **No preview output chosen means no preview at all:** no button, and P does nothing (owner, 2026-12-23). The second stream isn't opened.
- **The known machines:** a Mac mini M2 Pro and a Linux machine, each with one stereo USB-C interface. The Mac mini's headphone jack should appear as its own device; L1 checks it.
- **Later:** channel pairs on one interface (main on 1–2, preview on 3–4). That needs **one** stream with all channels, because the system would mix two together. Nobody has such an interface yet, so v1 leaves it out.

**Rules:**
1. **Never change the interface's settings.** On macOS, `cpal` switches the hardware to whatever sample rate and channel count the app requests (`set_physical_format`), which would disturb other software in the booth. So always open with the device's **current** configuration and resample ourselves.
2. **Always open a named device**, never "the system default". A default-output stream follows the system when a cable is pulled, straight to the computer's own speakers.
3. **If the device goes away:** pause at the current position, show the banner, keep everything else working. When it returns or another is chosen, the banner offers **Resume**. Sound never restarts on its own.
4. Keep the computer awake while playing: GPUI has `prevent_idle_sleep`, and `prevent_app_nap` for macOS.

**On macOS** there is only one backend, Core Audio, so nothing has to be chosen. Verified in L1 (`spikes/live-audio/RESULTS.md`, MacBook Pro M5 Pro, macOS 27.3, `cpal 0.18.2`):
- The 3.5 mm headphone jack appears as its own output device (`coreaudio:BuiltInHeadphoneOutputDevice`, "External Headphones") alongside built-in speakers (`coreaudio:BuiltInSpeakerDevice`), and both play simultaneously at different sample rates (48 kHz and 44.1 kHz) with zero bleed into the main callback.
- Opening a named device at `default_output_config()` preserves a 44.1 kHz hardware sample rate while resampling 48 kHz cache audio in the reader thread.
- Unplugging the active output delivers `StreamError::DeviceNotAvailable` ("Device disconnected") to the error callback without crashing, and Core Audio does not move the stream to the built-in speakers.
- Launch-to-DAC latency is 18–20 ms median and under 30 ms worst-case at the default 512-frame buffer (7.7–9.5 ms median at 64–128 frames), with zero >50 ms outliers.

**Linux backend: to be decided when L1's program runs there.** What is known:

| `cpal` backend | Lists outputs by name | Needs at runtime | Status |
|---|---|---|---|
| ALSA (default) | No. It lists ALSA names, not PipeWire's outputs | `libasound` | Works in the test |
| `pulseaudio` | Yes | nothing extra (pure Rust) | Found the outputs, but opening a stream failed with "Invalid argument" on PulseAudio 16. Untested on PipeWire |
| `pipewire` | Should | `libpipewire`, or the app won't start | Untested: PipeWire wouldn't run in the test container |

Also to check there: PulseAudio and PipeWire may **move a stream to another output** when its device is unplugged, which breaks rule 3. If so, the player must detect the move and pause.

### 3.5 Player interface

```rust
pub enum Command {
    Launch { track: TrackId, source: PcmRef, gain_db: f32 },
    Jump { to: Duration }, Pause, Resume, FadeOut, Stop,
    SetGain { gain_db: f32 },
    PreviewStart { track: TrackId, source: PcmRef, gain_db: f32, from: Duration }, PreviewStop,
    SetOutputs { main: Option<OutputId>, preview: Option<OutputId> },
    SetFades { crossfade: Duration, fade_out: Duration, fade_in: bool },
    SetFollower(Option<Follower>),   // what the playing track continues into
}
pub struct Follower { pub track: TrackId, pub source: PcmRef, pub gain_db: f32 }
pub enum PlayerEvent {
    Started { track: TrackId }, Continued { from: TrackId, to: TrackId },
    Ended { track: TrackId, why: EndReason },
    PreviewEnded { track: TrackId },
    OutputLost { which: Which, name: String }, OutputReady { which: Which },
    Underrun { which: Which },   // logged and counted, never shown
}
pub trait Output: Send {         // cpal in the app; a recorder in tests
    fn open(&mut self, id: &OutputId, render: RenderFn) -> Result<StreamInfo, OutputError>;
}
```

Position, meter and playing/paused state are read from atomics each frame, not sent as events.

## 4. Import

### 4.1 One pass per file

```
ffmpeg -v error -nostdin -i <file> -map 0:a:0 -ac 2 -ar 48000 -c:a pcm_f32le -f wav pipe:1
```

The output is read once and feeds three things together: the **cache file**, the **loudness meter** (`ebur128`: integrated, true peak, momentary) and the **waveform**.

- **Reading WAV from a pipe:** the data size is `0xFFFFFFFF`, because FFmpeg can't seek back to fix it. Walk the chunks to find `data` (byte 80 in the test, not the usual 44), then read to the end.
- Runs through the existing engine process control (D-30): cancelling, dying with the app, the journal. This adds `Engine::decode` (with a default body, so the existing test engines still compile) and `SpawnKind::Decode` to `loudnorm-core`. It is the only change to a frozen interface (build plan §3).
- **Workers:** the existing count (1–4), lowered to 1 while something is playing on a machine with 4 cores or fewer. FFmpeg runs at below-normal priority.
- Existing checks still apply: unreadable, empty, too short, silent, and damaged files (D-31, D-46). A file with some damage still plays; the pad says "Damaged file, may skip".

### 4.2 Waveform data

One entry per **1024 samples** (21 ms): peak, RMS and momentary loudness, one byte each. That is 42 KB for 5 minutes and 0.5 MB for an hour. Any width is drawn from this, so resizing never rereads audio.

Colour comes from loudness **after leveling, relative to house level**, so the same colour means the same loudness on every track.

### 4.3 Order of an import

1. The pad appears at once with the file's name.
2. In copy mode, the file is copied into the set. `std::fs::copy` already makes a storage-sharing clone on APFS.
3. Decode, measure and draw, showing progress on the pad.
4. The pad becomes ready, and `set.json` is saved.

If the app dies in between, the next launch finds the track without measurements and simply does steps 3 and 4 again.

## 5. Sets on disk

```
~/Music/Loudnorm Live/
└── Sunday, Dec 27.loudnormset/     macOS shows this folder as one file
    ├── set.json
    ├── Audio/      Opener.mp3, Hymn, live take.wav, …
    └── Waveforms/  <track id>.wave
```

```json
{
  "version": 1,
  "id": "0193f1c2-…",
  "name": "Sunday, Dec 27",
  "edited": "2026-12-23T01:40:04Z",
  "next": "t7",
  "tracks": [
    {
      "id": "t7",
      "name": "Opener",
      "color": "rose",
      "continues": true,
      "source": { "copied": "Audio/Opener.mp3" },
      "sha256": "…",
      "duration_ms": 219480,
      "loudness": { "integrated": -8.9, "true_peak": -0.1 }
    },
    {
      "id": "t8",
      "name": "Talk bed",
      "color": "grey",
      "source": { "linked": "/Users/…/Talk bed.wav" }
    }
  ]
}
```

- **`continues`** means: when this track ends, start the one after it. It is a mark on the track, not a link to a particular song, so it follows the order of the set. Missing means no.
- **Array order is pad order.** A track without `loudness` still needs preparing.
- **House level, fades and outputs are not here.** They belong to the computer (brief §4.5).
- **Saving:** 0.5 s after the last change, to a temp file, then renamed over the old one. A failed save shows a banner and keeps retrying; the set in memory is never dropped.
- **Damaged `set.json`:** moved aside like settings (D-18). The tracks are rebuilt from `Audio/`, so the songs survive even if names and colours don't.
- **Newer version:** opens read-only and says so.
- **Names:** `name` in the file is the truth. The folder name is a cleaned copy (the D-19 rules), with a number added if taken. Two songs with the same file name get a number too.
- **Duplicate** copies the folder under a new id. Clones make it nearly free on APFS and Btrfs.
- **Open from disk** on a removable or network drive copies the set to this computer first, then opens the copy.
- **One writer:** the app is already single-instance. If the file changed on disk since it was read (a synced folder), the app keeps both versions and says so.
- Unknown fields are kept when saving, so a small addition later doesn't need a new version.

## 6. The rules (`session.rs`)

All behaviour lives in one pure function: state plus an intent gives new state plus effects. No audio, files or clock inside, so every rule in the brief is a fast unit test.

```rust
pub enum Intent {
    PadKey(usize), LaunchNext, Select(TrackId), MoveSelection(Direction),
    PauseResume, FadeOut, Stop, Jump(JumpTo), TogglePreview, PreviewJump(Duration),
    OpenSet(SetId), NewSet, DuplicateSet, RenameSet(String), CopyLinkedIn, OpenFromDisk(PathBuf),
    AddFiles(Vec<PathBuf>), Locate(TrackId, PathBuf), Move(TrackId, usize),
    RenameTrack(TrackId, String), Recolor(TrackId, Color), Remove(TrackId),
    ToggleContinue(TrackId),
    Player(PlayerEvent), Import(ImportEvent),
}
pub fn reduce(state: &mut Session, intent: Intent) -> Vec<Effect>;
```

These must always hold, and are checked with random sequences of intents as well as by example:

1. `Select`, `MoveSelection`, `Move`, and every set intent produce **no playback effect**, apart from the `SetFollower` of rule 9.
2. Only `PadKey` and `LaunchNext` can produce `Launch`.
3. Launching the track that is already playing does nothing. So does launching one that isn't ready.
4. After launching Next, Next is the following ready track, wrapping at the end. After launching any other track, Next is unchanged.
5. The playing track can't be Next.
6. Opening another set changes neither the playing track nor the preview.
7. Launching the previewed track stops its preview. No other launch does.
8. Removing the playing track from the set doesn't stop it. It then has nothing to continue into.
9. **The player's follower is always up to date.** It is the track right after the playing one, in the playing track's own set, if the playing track is marked and the follower is ready. Otherwise it is none. Any intent that changes this produces one `SetFollower`.
10. `FadeOut` and `Stop` set the follower to none. Pausing and jumping keep it.
11. When a track continues and the follower was Next, Next moves on as in rule 4. Otherwise Next is unchanged. If the follower was being previewed, the preview stops.
12. The last track of a set is never marked. An intent that makes a marked track last removes the mark.

## 7. Keyboard

This was checked in the source of GPUI 0.3.0 (D-52), not by pressing keys. GPUI reports the **character** on a key, not its position. So keys can't be matched by their place on the keyboard, as the first draft of the brief wanted.

| Layout | What happens |
|---|---|
| QWERTY (the booth, owner 2026-12-23) | As designed |
| Cyrillic, Greek, Arabic, Thai… | Letters should work: on macOS and Linux, GPUI falls back to a Latin letter. Windows still needs checking |
| QWERTZ | Y and Z swap places compared with the grid |
| AZERTY | Q/A and W/Z swap, and **1–6 don't work without Shift** |

Rule for v1: match GPUI's `key`, so the key printed on the pad is always the right one to press. Nobody in the booth uses AZERTY, so its digits stay as they are.

**Held keys:** the brief says they don't repeat, and GPUI's `is_held` covers that on macOS, Windows and Wayland. **On X11 it is always false**, so holding Return would launch through the whole set. The app keeps its own list of pressed keys, and also ignores a press within 50 ms of the same key's release, because X11 can send repeats as release-and-press pairs.

## 8. Reused and new

**Reused as is:** engine process control, launch check, `plan_gain`, settings storage pattern, log, journal, instance lock, drag-and-drop fixes (D-42, D-43), startup guard, packaging and release pipeline.

**New crates** (versions checked on crates.io, 2026-12-23):

| Crate | For | Licence |
|---|---|---|
| `cpal` 0.18.2 | audio output | Apache-2.0 |
| `ebur128` 0.1.11 | loudness and true peak | MIT |
| `rtrb` 0.4.1 | lock-free ring buffer | MIT or Apache-2.0 |
| `rubato` 5.1.1 | resampling | MIT or Apache-2.0 |

All pass `deny.toml` as it stands, as do the crates `cpal` and `ebur128` bring in on Linux. `cpal`'s macOS and Windows crates, and what `rtrb` and `rubato` bring in, get checked when they're added. `assert_no_alloc` would **not** pass (BSD-1-Clause), which is why §2 uses our own counting allocator.

**Also needed:** `libasound2-dev` in CI and `libasound2` as a `.deb` dependency, entries in `deny.toml` for the two new workspace crates, and a regenerated `THIRD-PARTY-LICENSES.txt`.

## 9. Testing without speakers

- **Recording output:** the `Output` trait has a test version that runs the real mixer and keeps the samples. This checks loudness, fades, clicks, silence after stop, and preview never reaching main, on every CI run.
- **Loudness end to end:** ten generated tracks from −30 to −6 LUFS, played through the recording output, must each measure within ±1 LU of house level, or show the peak note.
- **Continue:** one sine wave cut into two files, the first marked to continue, must come out as one unbroken wave: no missing, extra or repeated samples.
- **Clicks:** a sine wave through every action in the §3.2 table must have no sample-to-sample step bigger than the wave's own.
- **Real hardware** still needs a person: launch time, long runs, unplugging. Each phase in `05` lists what to check by hand.

## 10. Risks

| Risk | Plan |
|---|---|
| `cpal` on macOS: never tested yet | L1, first thing |
| `cpal` on Linux: which backend works | Run the L1 program there before L6 |
| Slow launches (0.8–1.0 s outliers in the test) | L1 records every launch time, not just the average |
| GPUI redraw cost for the big waveform | Draw it once into an image, then only move the playhead (04 §5) |
| Disk full during import | Check free space first; the pad says "Not enough disk space" and playback is unaffected |
