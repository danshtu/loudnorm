# Loudnorm Live: UI spec

The exact look and behaviour of the main window, taken from the clickable mockup so it can be built without opening it. Rules come from `02-live-player-brief.md`; keys and drawing limits from `03-live-technical-design.md`.

Mockup (private to the owner): https://claude.ai/artifact/PMmnJag86EXrytzYs77RcD

| | |
|---|---|
| ![Pads](live-mockup/pads.png) **Pads**, the default view | ![List](live-mockup/list.png) **List** |
| ![Set menu](live-mockup/set-menu.png) **Set menu** | ![Settings](live-mockup/settings.png) **Settings** |
| ![Preview](live-mockup/preview.png) **Preview running**, on a computer with a second output | ![Missing and measuring](live-mockup/missing-and-measuring.png) **Another set open while a song plays**, with one file missing and one measuring. "Talk bed" is marked to continue but can't |
| ![Song menu](live-mockup/song-menu.png) **Right-click on a song** | |

The song and device names are samples.

## 1. Layout

Reference size 1280 × 800. Minimum 960 × 640. All sizes in logical pixels.

| Area | Height | Contents |
|---|---|---|
| Toolbar | 48 | app name; house level; output picker; settings |
| Now playing: header | 48, with 10 above | name and status; Pause, Fade out, Stop; elapsed and remaining time |
| Now playing: waveform | 132, with 12 above | waveform; 26-wide output meter at the right, 18 away |
| Next | 68 | name and status (324 wide, down to 236 in a window under 1200); 40-high waveform; Preview (only with a second output), Continue, Launch next |
| Set header | 56 | set name menu, summary; Add files, Pads/List switch |
| Pads or List | the rest, scrolls | 24 padding at the sides (List 14) |

- **When the window grows**, the waveform and pads get wider, and extra height goes to the set.
- **Pads:** 6 columns, 122 high, 12 apart, radius 10. At least 18 slots are drawn, so an empty grid keeps its shape. Always 6 columns, because the keys follow the keyboard's rows.
- **List:** rows 38 high; columns Key 5%, Title 24%, Waveform 45%, Leveling 19%, Length 7%.
- On macOS the toolbar is the title bar, with the system's own window buttons. On Linux and Windows use the title bar the current app has.

## 2. Colour

| Token | Value | Use |
|---|---|---|
| `bg.top` | `#151517` | toolbar, now playing, next |
| `bg.set` | `#1C1C1E` | lower half |
| `bg.popover` | `#2A2A2D` | set menu, settings, pads that aren't ready |
| `text` | `#F5F5F7` | |
| `text.dim` | `#A9A9B0` | labels, shortcuts |
| `text.popover` | `#B4B4BB` | small text in popovers |
| `warn` | `#FFC471` | warnings only |
| `preview` | `#7CC4FF` | everything about preview; also keyboard focus |
| `button` | white 7%, hover 12% | |
| `button.main` | `#F5F5F7`, text `#151517` | **Launch next only** |
| `selected` | white 16% | chosen segment in a switch |
| `on` | white 20% | the Continue button while it's on |
| `link` | `#D5DBE2`, arrow `#151517` | the connector between two songs; `warn` when the following song can't play |

**Loudness:** blue `#547ABA` → grey-blue `#A0B2C4` → amber `#F4B662`, blended by loudness relative to house level.

| After leveling | Colour |
|---|---|
| 12 LU or more below house level | blue |
| 4 LU below | grey-blue |
| 2 LU above or more | amber |

These three points are a first guess, since the mockup's sound is invented. Tune them on real songs in L6.

**Track colours.** New tracks take the next colour in turn, so neighbours differ; the user can change them.

| Name | Pad | Playing: rest | Playing: played part | Previewed part | List chip | List row, playing |
|---|---|---|---|---|---|---|
| Blue | `#294875` | `#1F3D69` | `#3B71BF` | `#355B92` | `#5286D3` | `#20385C` |
| Rose | `#69334E` | `#5D2843` | `#A94C7D` | `#834163` | `#BF6291` | `#52273D` |
| Teal | `#00564E` | `#004B43` | `#00897C` | `#006C62` | `#009E90` | `#00433D` |
| Purple | `#4E3C6F` | `#433263` | `#7C5DB5` | `#624D8B` | `#9073CA` | `#3D2F57` |
| Grey | `#44484E` | `#3A3D44` | `#6E7279` | `#575B62` | `#82868E` | `#35383E` |

There is no amber or orange track colour, because amber already means loud or a warning.

## 3. Text

System font (SF on macOS, the desktop's UI font on Linux). Numbers that change use tabular figures.

| Use | Size, weight |
|---|---|
| Playing track name | 21, semibold |
| Remaining time | 30, light |
| Set name | 15, semibold |
| Pad name, Next name | 14, semibold |
| Buttons, table, general | 13; buttons medium |
| Status lines, pad details | 12 |
| Shortcuts, table headings, meter value | 11 |

Long names end in "…". Minus signs are real minus signs (−). Times are `m:ss`, or `h:mm:ss` from one hour.

## 4. Parts

### Pad

| State | Background | Second line | Extra |
|---|---|---|---|
| Ready | pad colour | `3:40` | silhouette, white 20% |
| Can't reach house level | pad colour | `1:04 · 2.5 dB low`, in `warn` | |
| Next | pad colour | `Next · 4:28` | white ring: 2 px, with a 2 px gap |
| Playing | "rest" colour, filled from the left with "played part" | `−2:24` | |
| Previewing | filled with "previewed part" | `previewing 0:04` | |
| Measuring or preparing | `bg.popover`, filled with white 8% | `Measuring…` or `Preparing…` | silhouette, white 7% |
| File missing | `bg.popover` | `File missing`, in `warn` | **Locate…** button |
| Can't be used | `bg.popover` | the reason, in `warn` | |
| Empty slot | white 3% | first one says `Drop audio here` | |

- The key sits in the top right corner (24 × 24, radius 6, black 30%). Pads after the 24th show "–".
- **A click or double-click selects. Nothing else.** There is no hover play button, on purpose.
- Dragging reorders. Right-click: **Continue into Opener** (with a tick when on; `Nothing follows this song`, disabled, on the last one), then Rename, Colour, Show in Finder / file manager, Remove. The mockup only has the first item. Right-clicking doesn't select the song.

### Connector

Shown after every song marked Continue.

- **Pads:** a pill, 28 × 22, radius 11, centred on the gap between the two pads at half their height, with an arrow and a 2 px edge in `bg.set`. When the following song is on the next row, there are two pills: one at the right end of the row and one at the left start of the next. They sit in the 24 px margin.
- **List:** a bar, 4 wide, from the bottom of one key to the top of the next.
- `link` colour, or `warn` when the following song is missing, can't be used, or isn't ready yet.
- It's a sign, not a button. Clicks go to the pad under it.

### Now playing

| Situation | Name | Status line |
|---|---|---|
| Playing | track name | `Playing · leveled −9.1 dB` |
| Playing, other set open | track name | `Playing · from Sunday, Dec 27 · leveled −9.1 dB` |
| Playing or paused, will continue | track name | `Playing · then Reflection (piano) · leveled −6.8 dB` |
| Playing or paused, marked but can't continue | track name | `Playing · stops after: Closer isn’t ready · leveled +1.0 dB`, in `warn` |
| Crossfading | new track | `Crossfading from Opener` |
| Fading out | track name | `Fading out` |
| Paused | track name | `Paused · leveled −9.1 dB` (wins over crossfading and fading) |
| Nothing | `Nothing playing` | `Launch next starts Bright Morning`, `Click a pad to line it up`, or `This set is empty` |

- Pause becomes **Resume** while paused. All three buttons are disabled when nothing plays.
- **Clicking the waveform without the modifier** shows `Hold ⌥ and click to jump` after the status for 2.5 s. On Linux and Windows it says `Hold Ctrl`.
- The meter's number is short-term loudness in LUFS.

### Next

| Situation | Status line |
|---|---|
| Ready | `4:28 · leveled −6.8 dB` |
| Can't reach house level | `1:04 · plays 2.5 dB low, to avoid clipping`, in `warn` |
| Will continue | `4:28 · leveled −6.8 dB · then Reflection (piano)` |
| Marked but can't continue | `10:00 · leveled +1.0 dB · stops after: Closer isn’t ready`, in `warn` |
| Being previewed | `Previewing 0:04 · External Headphones`, in `preview` |
| Another track is being previewed | `Previewing Opener 0:42`, in `preview` |
| Not ready | `Not ready to play` |

- **Continue** (L) switches the mark of the selected song on and off. While on, its background is `on`. Disabled on the last song of the set.
- **Preview** (P) isn't drawn at all until a preview output is chosen. It becomes **Stop preview** while one runs.
- During a preview, a plain click on this waveform moves the preview.

### Set header and menu

- Summary: `10 tracks, 39 min · all ready`, `· measuring 1`, `· 2 linked`; `1 file missing` in `warn`.
- The set name opens the menu (372 wide, radius 12): the sets, newest first, scrolling after about four and a half; then **New set**, **Duplicate this set**, **Copy 2 linked files into this set** (only if there are any), **Rename**, **Open from disk…**; then one line of help.
- New and Duplicate go straight into renaming, with the name selected. Return or Esc finishes. An empty name becomes `Untitled set`.

### Settings

A 348-wide popover under the settings button, not a separate window. It is about 640 high, so it scrolls in a small window.

| Setting | Choices | Default |
|---|---|---|
| House level, in LUFS | −14, −16, −18, −23 | −18 |
| Crossfade when launching | Off, 1 s, 2 s, 4 s | 2 s |
| The new song starts | At full level, Fading in (disabled while the crossfade is Off) | At full level |
| Fade-out length | 2 s, 3 s, 5 s, 8 s | 3 s |
| When adding audio to a set | Copy into the set, Leave in place | Copy |
| Peak ceiling | shown, not editable in v1 | −1.0 dBTP |
| Preview output | Off, and every output except the main one | Off. Help text: `Hear the next song in headphones first. Needs a second output, such as the headphone jack.` |

The main output is in the toolbar, where it's always visible.

### Banner

One line above the set, `bg.popover` with a `warn` icon. It never covers the transport and never takes the keyboard.

| Event | Text | Button |
|---|---|---|
| Output lost | `USB-C Audio Interface was disconnected. Playback is paused.` | Choose output |
| Output is back | `USB-C Audio Interface is back.` | Resume |
| Preview output lost | `External Headphones was disconnected. Preview is off.` | |
| Can't save | `Can't save this set: the disk is full.` | Try again |
| Set from a newer version | `This set was made with a newer Loudnorm Live. You can play it but not change it.` | |
| Changed elsewhere | `This set was changed on another computer. Both versions were kept.` | Show |

## 5. Building it in GPUI

- **Waveforms are pictures.** Draw each one once, off the UI thread, into a `RenderImage` (BGRA) for its exact size and screen scale, and show it with `paint_image`. GPUI gradients have only two colour stops, so the loudness colours can't be a gradient fill. Redraw only when the size, scale, house level or track changes.
- Two layers: peaks at 55% opacity (45% in Next), and the RMS body on top at full strength (90% in Next).
- The played part is a dark overlay (`bg.top` at 68%) up to the playhead, not a second picture.
- **Refresh 30 times a second** while playing or previewing, and not at all otherwise. The playhead moves about 5 pixels a second on a 4-minute song.
- **Keys:** one `on_key_down` on the window's root, not key bindings, so held keys can be filtered (03 §7). Skip it while a text field has focus.
- After any mouse click, focus returns to the root, so Space and Return always mean the transport. Tab still moves through the buttons, and a button focused that way gets its own Space and Return.
- **Reuse** `drop_fix.rs`, `complete_x11_drop` and `reduced_motion` from the current app.
- Accessibility: every control has a name, every pad reads as "Opener, key 2, playing, continues into Bright Morning", and no state is shown by colour alone.

## 6. Keys

The brief's table (§4.4) is the full list. Platform differences:

| Action | macOS | Linux, Windows |
|---|---|---|
| Jump by click | ⌥-click | Ctrl-click |
| Jump 5 s | ⌥← ⌥→ | Ctrl← Ctrl→ |
| New, open, duplicate set | ⌘N ⌘O ⌘D | Ctrl+N, Ctrl+O, Ctrl+D |
| Add files | ⌘I | Ctrl+I |
| Settings | ⌘, | Ctrl+, |

- In Pads the arrow keys move by column and row; in List, only up and down. They skip the playing track.
- **Esc** closes an open menu or settings first. Only when nothing is open does it fade out. **⇧Esc always stops at once**, whatever is open.
- Pad keys work with Caps Lock on. They do nothing with Ctrl, ⌘ or ⌥ held.
