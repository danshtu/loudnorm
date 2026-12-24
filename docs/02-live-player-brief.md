# Loudnorm Live: product brief (v1.0)

Status: **ready to build from** (2026-12-23). Owner decisions are in §10. No product questions are open.

| Next to read | For |
|---|---|
| [`03-live-technical-design.md`](03-live-technical-design.md) | how it's built, with the measurements behind it |
| [`04-live-ui-spec.md`](04-live-ui-spec.md) | exact layout, colours, texts and keys, with screenshots |
| [`05-live-build-plan.md`](05-live-build-plan.md) | setup, phases, gates |

Clickable mockup: https://claude.ai/artifact/PMmnJag86EXrytzYs77RcD (private to the owner). This replaces the product direction in `00-agent-handoff.md` §2–4. That spec listed playback and waveform display as out of scope (§4.5). **Live replaces the batch app** (owner, 2026-12-23). The engine, settings, log and release work the old app produced are kept (see §8).

## 1. The job

At a live event, an operator plays tracks that nobody prepared. Each track has to leave the console at the **same loudness with the fader at 0**, and the operator has to **see what's coming**, such as a quiet intro, a loud chorus or a long fade, before it happens.

So the app is three things, in this order of importance:

1. **A launcher.** A grid of pads, one per track. One key plays it.
2. **A leveler.** Every imported track is measured and plays at one house level.
3. **A visual guide.** A waveform that shows how loud the track gets over time, with a playhead.

Converting files (exporting normalized copies) is the app's old job. It comes back inside Live in v1.1 (§5).

## 2. Principles

1. **Fader at 0 = house level, for every track.** This is the reason the app exists.
2. **Nothing interrupts the show.** No modal dialogs while audio plays. Importing and analysis never cause a glitch. A problem shows as a banner, not a popup.
3. **One action, one predictable result.** Large targets, no hidden modes, and no accidental double-triggers.
4. **Originals are never touched.** Normalization is a gain applied at playback. By default importing copies the file into the set as is (§4.5); nothing else is written unless the user exports.
5. **Small scope.** If a feature isn't needed to play the next track well, it waits.

## 3. How normalization works (recommendation)

- **On import:** measure each track (EBU R128 integrated loudness and true peak) and build its waveform, while decoding it. A 5-minute song took 2–4 s in tests. The old app's own measuring pass took 12 s, so it isn't used here (`03` §1).
- **At playback:** apply the gain `house level − measured loudness` in real time. No new file is written, so it's instant, lossless and reversible. This is how ReplayGain works.
- **Peak safety:** the gain is capped so the true peak stays under the ceiling (existing decision D-27). A capped track plays a little under house level, and its pad shows a badge such as `−2.1 dB`.
- **Default house level: −18 LUFS, changeable in Settings** (−14, −16, −18, −23). This is lower than the old app's −14. A live feed goes through a console, so headroom is free there. At −18, very few tracks are peak-capped, so almost every track truly matches. At −14, dynamic tracks hit the ceiling and come out quieter, which is the "push it into plus dB" problem.

## 4. Version 1 features (must have)

### 4.1 Import
- Drag files or a folder onto the window, or use Add files (⌘I). Accept every format the bundled engine decodes: MP3, WAV, AIFF, FLAC, M4A/AAC, OGG, Opus.
- Analysis runs in the background. A pad shows its progress and can't be launched until it's ready, which takes a few seconds.
- Results are cached, so re-importing a known file is instant.
- Bad file: the pad shows a short reason ("Can't read this file"). If a set's own copy is gone (a half-synced cloud folder, for example), the pad shows "File missing" with a **Locate…** action.

### 4.2 The set: pads or list (the launcher)
- The lower half shows the same set two ways, switched with one control: **Pads** (a launchpad grid) or **List** (rows in running order, each with its waveform, leveling and length). Selection, playback and preview carry over between them.
- Each pad shows the track name, length, a small waveform, a colour, and a peak-cap badge when one applies.
- **Mouse clicks in the pads or the list never start, stop or change playback** (owner decision, 2026-12-23). A click or double-click only selects the track as Next. There are no play or preview buttons inside the set.
- **A track is launched in one of two ways:** press the key shown on its pad, or select it and use **Launch next** (or Return) in the top half.
- **Pad keys** follow the keyboard's own rows: 1–6, Q–Y, A–H, Z–N, which covers the first 24 pads. The key printed on the pad is always the one to press. The booth uses QWERTY; other layouts are in `03` §7. The list shows the same keys. Tracks past the 24th have no key and are launched by selecting them.
- **Key safety:** the key of the track already playing does nothing, so a double press can't restart or stop it. Held keys don't repeat. Keys of missing or still-measuring tracks do nothing. Keys are off while typing in a text field.
- Launching the Next track moves Next to the following ready pad. Launching a different track by key leaves Next where the operator put it.
- **One track plays at a time** (owner decision). Launching a new track fades the current one out (crossfade length is a setting, default 2 s). **The new song starts at full level**, so its first beat isn't lost. A setting makes it fade in instead (owner decision).
- **When a song ends, playback stops** and Next stays lined up, unless the song is marked to continue (§4.2a).
- The playing pad is clearly lit and shows time remaining.
- Reorder pads by dragging, and rename, recolour or remove them from the context menu.

### 4.2a Continue into the next song (owner decision, 2026-12-23)
- Any song can be marked **Continue**: when it ends, the song right after it in the set starts at once, with no gap and no crossfade. The mark belongs to that song in that set, and is saved with it.
- **A connector shows it:** an arrow between the two pads, or a bar between their keys in the list. It turns amber when the following song can't play. The status line says the same in words: "then Reflection (piano)".
- **"After" means the order of the set, not what is lined up as Next.** Lining up another song doesn't break a link. To go somewhere else, launch the other song or switch Continue off.
- **Switched on and off** with the Continue button in the top half (key L) for the selected song, or by right-clicking any song, including the one playing. The connector itself can't be clicked, and a plain click in the set still changes nothing.
- **It never surprises.** Fade out and Stop end playback and don't continue. If the following song is missing or not ready, playback stops; it never skips ahead. The last song can't be marked, and a marked song that becomes last loses its mark, so a file added later doesn't start by itself.
- Continuing works inside the playing song's own set, even while another set is open.

### 4.3 Now playing (the waveform)
- A large waveform of the current track, **coloured by loudness over time**, so quiet and loud sections stand out at a glance. It shows the playhead, elapsed time and remaining time.
- A smaller waveform of the **selected next track** below it, so the operator can see what's coming.
- **⌥-click the waveform to jump** (owner decision). A plain click, double-click or drag does nothing to the song and shows "Hold ⌥ and click to jump". ⌥← and ⌥→ move 5 seconds. A jump has a very short fade, so it doesn't click. On Windows and Linux the key is Ctrl, because many Linux desktops use Alt-drag to move windows.
- The Next waveform needs no modifier during a preview, since only the headphones hear it.

### 4.3a Preview (cue), only with a second output
- **Preview needs a second audio output.** Until one is chosen in Settings, there is no Preview button, and P does nothing (owner decision, 2026-12-23). The booth's Mac mini and the Linux machine each have one stereo interface. The Mac mini also has a headphone jack, which should count as a second output; L1 checks that.
- The Next row has a **Preview** button (key P) for the selected track. Selecting another track doesn't stop a running preview. Preview plays the track on a **second output** (such as the headphone jack), never the main output. Main and preview are always two different devices in v1.
- The Next waveform shows the preview playhead, so the operator can scrub through a track to find the loud part before launching it.
- Launching a track that is being previewed stops the preview.

### 4.4 Transport and output
- Buttons for **Play/Pause**, **Fade out** (length is a setting, default 3 s) and **Stop**.
- One output meter showing peak and short-term loudness, so the operator can see what's leaving the app.
- **Output device picker** (built-in, USB or Thunderbolt interface), remembered between launches. If the device disappears mid-show, a banner appears. The app never switches to the computer's own speakers by itself.
- Keyboard shortcuts:

  | Key | Action |
  |---|---|
  | 1–6, Q–Y, A–H, Z–N | Launch that pad |
  | ↑ ↓ ← → | Select pad |
  | Return | Launch selected |
  | Space | Pause / resume |
  | Esc | Fade out |
  | ⇧Esc | Stop now (panic) |
  | ⌥← ⌥→ | Jump 5 s back or forward |
  | L | Continue after the selected song: on or off |
  | P | Preview selected on the preview output, if there is one |

### 4.5 Sets: preparing a service ahead of time
- **A set is one service.** It holds the tracks, their order and names, the colours, which songs continue, what was lined up as Next, and each track's loudness and waveform, so it opens ready to play with nothing to measure again.
- **Sets save themselves.** There is no Save button and no "save changes?" question. The app starts with the last set open and nothing playing.
- **Audio is copied into the set by default** (owner decision), with an app-level setting, **When adding audio to a set: Copy into the set / Leave in place**. It applies to files added from then on and never changes files already in a set. A copied file can't be broken by clearing out Downloads.
- **Disk space:** on a Mac's own APFS drive, copies and duplicated sets are made as clones, which share storage with the original, so they cost almost nothing until the original is deleted. Copies to or from another drive take full size.
- **Files left in place are "linked".** The set shows how many it has ("2 linked"), and its menu gains **Copy 2 linked files into this set**, for before it moves to another computer. A linked file that has moved shows as missing; Locate… follows the current setting.
- **Moving between Macs** happens sometimes, though most services are prepared and run on one Mac. The set travels as one item by AirDrop, USB stick or shared folder. **Open from disk…** on a removable or network drive copies the set to this computer first, so pulling the stick out mid-service can't stop it. If a set with that name is already here, both are kept; nothing is overwritten.
- **The set's name is the menu.** It lists the sets with track count, length, last edit and any missing files, then New set, Duplicate this set, Rename and Open from disk… (plus copying in linked files, when there are any). Duplicate is how last week's service becomes this week's. New and Duplicate go straight to naming. The File menu has the same actions (⌘N, ⌘O, ⌘D) plus Show in Finder.
- **Readiness at a glance.** Beside the name: "10 tracks, 39 min · all ready", or in amber what's wrong.
- **Opening a set never interrupts sound.** The playing track, its waveform and any preview carry on, and the top half says which set the track came from. Pad keys switch to the newly opened set. Its lined-up track comes back too.
- **On disk:** a folder per set in `~/Music/Loudnorm Live/`, holding a versioned `set.json` and an `Audio/` folder. macOS shows it as one file that opens with a double-click; Windows and Linux see a normal folder. Writes are atomic, as for settings. A set from a newer app version opens read-only rather than being rewritten.
- **What isn't in a set:** house level, peak ceiling, fades and output devices. They belong to the computer and room, so a set prepared at home plays at the booth's level through the booth's interface.

### 4.6 Settings
- One small settings panel: house level, peak ceiling, crossfade length, how the new song starts, fade-out length, copy or leave in place, main output, preview output.

## 5. Next (v1.1, after v1 is used at a real event)

- **Export normalized copies** (the converter): select pads, choose Export, pick a format. The existing pipeline does this. First in line, because the batch app it comes from is gone once Live ships.
- **Per-pad trim** (±dB), **start and end points** (skip a silent intro), **loop**.
- **Layering mode** (several tracks at once, for example a pad or ambience under speech).
- **Output limiter**, so peaky tracks can reach house level instead of being capped.
- **MIDI controller / Stream Deck** mapping.
- **Channel pairs:** main on outputs 1–2 and preview on 3–4 of one interface.

## 6. Not doing

Effects or EQ, tempo sync or beat-matching, quantized clip launching or scenes, recording, audio editing, metadata editing, and video. Also streaming-service tracks: Spotify and Apple Music downloads are DRM-protected and can't be imported, so only real files work.

## 7. Interface

The Mac is the main platform, and it should feel like a native Mac app: dark (it's used in dark rooms), SF fonts, standard menus and ⌘ shortcuts, full-screen support. **`04-live-ui-spec.md` has the exact layout, colours and texts**, taken from the mockup; these are the rules behind it.

- **Top half: the waveform.** The playing track, drawn as a continuous detailed waveform with no box around it. Blue is quiet and amber is loud. The part already played is dimmed, so the bright part is what's still to come. The Next track sits under it on one line, beside Continue and Launch next (and Preview, when there is a second output).
- **Bottom half: the set**, as pads or a list (§4.2).
- **Pads are solid colour**, with the track's waveform as a silhouette along the bottom. A playing pad fills from left to right as it plays. The Next pad has a white ring. Empty slots stay faintly visible, so the grid keeps its shape.
- **Colour means one thing at a time.** Pad colour identifies the track (chosen by the user); blue to amber is loudness; amber text is a warning. No borders around panels, and only one bright button: Launch next.
- Every pad and row shows its key. Play controls live only in the top half, each labelled with its shortcut. **Pads** is the default view.

## 8. What this means for the existing code

| Keep as is | Change | New |
|---|---|---|
| Bundled, pinned FFmpeg and its launch check (D-22, D-45) | The per-file pipeline becomes an **analysis job**: measure, plus waveform and short-term loudness data, with no encode | **Playback engine:** decode, output device, real-time gain, fades, meter |
| Gain planning with peak cap (D-27, D-28). The measuring itself moves into Rust | The queue feeds pads instead of export rows | **Pad grid, now-playing and waveform views** (the GPUI views are rewritten) |
| Settings storage, log, single instance, packaging, release pipeline | Settings: new fields (house level, fades, device). Export settings move under Export | Set folders: storage, autosave, audio copying, open and duplicate |
| | The batch window is removed at release (`05`, L8). Its export code stays for v1.1 | |

The playback engine is the one real unknown, so it is tested first, on real hardware: [`briefs/L1-audio-test.md`](briefs/L1-audio-test.md). An earlier idea, decoding whole tracks into memory, was dropped: an hour of audio needs 1.4 GB. Decoded audio goes to a cache on disk instead (`03` §3.1).

## 9. Version 1 is done when

- Ten tracks of very different loudness, with the fader at 0, all play within ±1 LU of house level, except tracks with a visible peak-cap badge.
- Launch-to-sound is under 50 ms. A crossfade has no click or gap.
- A song marked Continue runs into the next with no gap. An unmarked song stops at its end. A song that is faded out or stopped never continues.
- A 5-minute MP3 is playable within 5 s of dropping it.
- Importing 30 files while a track plays causes no audible glitch.
- Unplugging the output device shows a banner and doesn't crash. Plugging it back in and choosing it again works.
- Quitting and relaunching restores the set exactly, and so does a crash or force-quit, losing at most the last few seconds of edits.
- A set prepared on one Mac, copied to another that has none of the original files, opens with every track ready and plays. The same goes for a set opened from a USB stick that is then removed.
- No plain click, double-click or drag anywhere in the window moves the position of the playing song.
- Opening, creating and duplicating sets while a track plays causes no audible glitch.
- With a second output, preview plays only there; nothing of it reaches the main output. Without one, there is no way to start a preview.

## 10. Owner decisions

1. **One track at a time** in v1, with a crossfade on launch. Layering stays in §5.
2. **House level −18 LUFS** by default, changeable in Settings.
3. **Preview on headphones is a v1 feature**, but only where there is a second output (2026-12-23, §4.3a).
4. **Platforms: macOS first.** Windows and Linux builds continue, but they follow macOS: a macOS-only problem can block a milestone, and a Windows or Linux one is fixed afterwards. Existing CI for all three stays on. **Development happens on a Mac**, with Linux checked after (2026-12-24; the day before, the plan was Linux first).
5. **Clicks in the pads or list never affect playback** (2026-12-23, §4.2).
6. **Services can be prepared ahead and reopened** (2026-12-23, §4.5), mostly on the same Mac and sometimes on another.
7. **Audio is copied into the set by default**, with an app-level setting to leave files in place (2026-12-23, §4.5).
8. **Jumping within the playing song needs ⌥** (2026-12-23, §4.3).
9. **Live replaces the batch app** (2026-12-23).
10. **A launched song starts at full level**, with a setting to fade in (2026-12-23, §4.2).
11. **Playback stops at the end of a song**, unless that song is marked to continue into the one after it (2026-12-23, §4.2a).
12. **The app is called Loudnorm Live** (2026-12-23).
13. **Exporting normalized files waits for v1.1** (2026-12-23, §5). The first release has no export.
