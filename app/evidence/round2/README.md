# Review round 2 evidence (2026-11-29)

Final code of the fix round, packaged AppImage, real Thunar drags.

- `x11/`: `app/scripts/linux-x11-e2e.sh`, **35/35 checks** (`checks.txt`). New: Tab, Ctrl+, and Esc before the first drag (`02-drag-hover.png`, `03-dropped.png`: the floating "2 skipped" notice, rows unmoved, Cancel × in its own slot); Tab before the duplicate drag; 40 files with long Japanese names, GPUI read 14 paths and the app completed the list to 40 (`07b-forty-files.png`, `app.log`: `X11 drop: GPUI read 14 paths, the property holds 40`); a drag right after Esc on the close prompt. Outputs at −14.30 / −13.95 / −14.01 / −14.21 LUFS.
- `wayland/` (weston nested, by hand): drag after Tab, Ctrl+, and Esc with no pointer move in the window (hover shown, 7 paths); 41 long-named files after a Tab (all 41 delivered, no 4 KB limit on Wayland); blue focus ring on radios in light and dark; `-18,5` shown and saved as −18.5; the D-35 dialog with "Keep the originals" as the default (Enter kept the suffix, log `overwrite original: kept the originals`); the conflict control disabled in overwrite mode; an invalid suffix reverting to the saved one on blur.
