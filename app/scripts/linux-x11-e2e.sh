#!/usr/bin/env bash
# The handoff §3 flow on Linux X11, end to end, with a real file manager.
#
# Starts Xvfb, a private D-Bus session (xdg-desktop-portal + its GTK
# backend, so Reveal goes through the portal as on a desktop), Thunar and
# the packaged app (the AppImage, extracted). xdotool drags real audio files
# from Thunar into the app with the X pointer: a real XDND drop, no
# synthetic GPUI events. Then it checks, from the app's log, D-Bus and the
# files on disk:
#   - the defaults note is dismissed and that persists in settings.json
#   - drags work right after key presses (Tab, Ctrl+, / Esc, Esc on the
#     close prompt) with no plain pointer move in the window first (GPUI
#     0.3.14 ignored them; see app/src/views/drop_fix.rs)
#   - all 7 dropped paths arrive byte-exact (non-Latin names included)
#   - the folder and the .txt are rejected; 5 files are queued
#   - the corrupt file fails with "Can't read this file"; the rest finish
#   - outputs sit next to the originals and re-measure at -14 +-0.5 LU;
#     the originals are unchanged
#   - Reveal asks the file manager to select the exact output file
#   - dropping the same files again queues nothing and highlights the rows
#   - 40 files with long Japanese names (a URI list over GPUI's 4 KB X11
#     read) all arrive
#   - while a long file is processing, Ctrl+Q asks first: Esc keeps
#     working, Enter cancels and closes; no partial file is left behind
# Screenshots and logs go to $OUT.
#
# Usage: APPIMAGE=target/packages/loudnorm_0.1.0_x86_64.AppImage \
#        app/scripts/linux-x11-e2e.sh
#   or   BIN=target/release/loudnorm app/scripts/linux-x11-e2e.sh (dev)
# Needs (Arch names): xorg-server-xvfb xdotool imagemagick thunar
#   xdg-desktop-portal xdg-desktop-portal-gtk mesa vulkan-swrast
#   noto-fonts-cjk python. FIXTURES defaults to fixtures/generated
#   (`cargo xtask gen-fixtures`).
#
# Side effects stay in a temp dir (test files, XDG config/data/cache homes
# for the app, Thunar and the portal), removed on exit. Only processes this
# script started are stopped.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
OUT=${OUT:-$repo/target/e2e/x11}
FIXTURES=${FIXTURES:-$repo/fixtures/generated}
DISP=${DISP:-:77}
mkdir -p "$OUT"
rm -f "$OUT"/*.png "$OUT"/*.log "$OUT"/*.txt

if [[ -z "${INNER:-}" ]]; then
  work=$(mktemp -d)
  Xvfb "$DISP" -screen 0 1600x900x24 -nolisten tcp > "$OUT/xvfb.log" 2>&1 &
  xvfb=$!
  trap 'kill $xvfb 2>/dev/null || true; rm -rf "$work"' EXIT
  sleep 1
  mkdir -p "$work/config" "$work/cache" "$work/data"
  rc=0
  INNER=1 WORK="$work" DISPLAY="$DISP" XDG_CONFIG_HOME="$work/config" \
    XDG_CACHE_HOME="$work/cache" XDG_DATA_HOME="$work/data" \
    XDG_CURRENT_DESKTOP=gtk dbus-run-session -- "$0" "$@" || rc=$?
  exit $rc
fi

# ---- inside Xvfb + a private session bus ----------------------------------
unset WAYLAND_DISPLAY
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT
shot() { import -window root "$OUT/$1.png"; echo "screenshot $1.png"; }
log() { echo "[e2e] $*"; }

# The app: the AppImage's own AppRun (its engine, its layout), or a binary.
if [[ -n "${APPIMAGE:-}" ]]; then
  (cd "$WORK" && "$APPIMAGE" --appimage-extract > /dev/null)
  APP=("$WORK/squashfs-root/AppRun")
  FFMPEG=$WORK/squashfs-root/usr/libexec/loudnorm/ffmpeg
else
  APP=("${BIN:-$repo/target/release/loudnorm}")
  FFMPEG=${FFMPEG:-$repo/engine/bin/x86_64-unknown-linux-gnu/ffmpeg}
fi
test -x "$FFMPEG"

# Test files: real audio with non-Latin names, a corrupt file, a non-audio
# file and a folder. A long file in its own folder for the close test.
dir=$WORK/drop
mkdir -p "$dir" "$WORK/long"
cp "$FIXTURES/ebu3341-1k-stereo-23dbfs.wav" "$dir/tést 音楽 file (1).wav"
cp "$FIXTURES/pink.flac" "$dir/Ünïcödé — 日本語 mix.flac"
cp "$FIXTURES/pink.ogg" "$dir/привет мир.ogg"
cp "$FIXTURES/pink.mp3" "$dir/space & quote's [x].mp3"
head -c 300000 /dev/urandom > "$dir/broken.wav"
echo "not audio" > "$dir/notes.txt"
mkdir "$dir/a folder"
"$FFMPEG" -hide_banner -loglevel error -f lavfi -i "sine=frequency=440:duration=10800" \
  -ac 1 -ar 22050 -c:a flac "$WORK/long/long take.flac"
"$FFMPEG" -hide_banner -loglevel error -f lavfi -i "sine=frequency=1000:duration=2" \
  -ac 1 -ar 22050 "$WORK/long/after prompt.wav"
# 40 long non-Latin names: about 11 KB of URI list.
mkdir -p "$WORK/many"
for i in $(seq -w 1 40); do
  cp "$WORK/long/after prompt.wav" "$WORK/many/とても長い日本語のファイル名を持つテスト用の音声ファイル番号$i.wav"
done
(cd "$dir" && sha256sum -- *.wav *.flac *.ogg *.mp3) > "$OUT/originals-before.txt"
log "test dir: $dir"

# Portal frontend and GTK backend, started here so they see this session's
# DISPLAY and XDG_CURRENT_DESKTOP (Reveal: OpenURI -> FileManager1).
/usr/lib/xdg-desktop-portal-gtk > "$OUT/portal-gtk.log" 2>&1 &
pids+=($!)
sleep 1
/usr/lib/xdg-desktop-portal > "$OUT/portal.log" 2>&1 &
pids+=($!)
dbus-monitor --session \
  "interface='org.freedesktop.FileManager1'" \
  "interface='org.freedesktop.portal.OpenURI'" > "$OUT/dbus.log" 2>&1 &
pids+=($!)

wait_log() { # PATTERN TIMEOUT_S: waits for a line in the app log
  local i
  for i in $(seq 1 $(($2 * 4))); do
    grep -q -- "$1" "$OUT/app.log" 2>/dev/null && return 0
    sleep 0.25
  done
  echo "timed out waiting for /$1/"; return 1
}

"${APP[@]}" > "$OUT/app.log" 2>&1 &
app=$!
pids+=($app)
wait_log "engine ok" 30
app_win=$(timeout 20 xdotool search --sync --name '^Loudnorm$' | head -1)
xdotool windowmove "$app_win" 820 30 windowsize "$app_win" 760 640
AX=820 AY=30

thunar "$dir" > "$OUT/thunar.log" 2>&1 &
pids+=($!)
th_win=$(timeout 20 xdotool search --sync --onlyvisible --class 'Thunar' | tail -1)
xdotool windowmove "$th_win" 0 30 windowsize "$th_win" 800 620
sleep 3
shot 00-idle

# The one-time note: dismiss it; the setting must persist (autosave).
xdotool mousemove $((AX + 721)) $((AY + 65)) click 1
sleep 1.5
shot 01-note-dismissed

drag() { # FROM_X FROM_Y TO_X TO_Y [SHOT]: a slow, real pointer drag
  xdotool mousemove "$1" "$2" sleep 0.3 mousedown 1
  for i in $(seq 1 30); do
    xdotool mousemove $(($1 + ($3 - $1) * i / 30)) $(($2 + ($4 - $2) * i / 30))
    sleep 0.05
  done
  sleep 1
  [[ -n "${5:-}" ]] && shot "$5"
  xdotool mouseup 1
}

# Keyboard first: Tab, then open and close Settings. The drag below starts
# in Thunar, so the app sees no plain pointer move before it.
xdotool windowfocus --sync "$app_win"
xdotool key --clearmodifiers Tab
sleep 0.3
xdotool key --clearmodifiers ctrl+comma
wait_log "settings opened" 5
xdotool key --clearmodifiers Escape
wait_log "settings closed" 5
sleep 0.5

# Select all 7 items in Thunar and drag them into the app.
xdotool windowfocus --sync "$th_win" key --clearmodifiers ctrl+a
sleep 1
drag 374 140 1200 420 02-drag-hover
sleep 1
shot 03-dropped
# Keep the app unfocused while the batch runs (as a user would).
xdotool windowfocus "$th_win"
wait_log "batch finished" 120
sleep 1
shot 04-batch-finished
sleep 10 # the drop notice goes away
shot 05-rows

# Reveal the WAV's output (third row).
xdotool mousemove $((AX + 668)) $((AY + 311)) click 1
sleep 4
shot 06-reveal

# A file already in the queue, dropped again: not queued twice, its row
# lights up. Reveal opened a new Thunar window on top; use that one, and
# select only broken.wav (the outputs are in the folder now).
th_win=$(xdotool search --onlyvisible --name '^drop - Thunar$' | tail -1)
xdotool windowmove "$th_win" 0 30 windowsize "$th_win" 800 620
sleep 1
xdotool windowfocus --sync "$app_win"
xdotool key --clearmodifiers Tab
sleep 0.3
xdotool windowfocus --sync "$th_win"
xdotool mousemove 374 140 click 1
sleep 0.5
drag 374 140 1200 220 ""
sleep 0.6
shot 07-duplicate-highlighted
sleep 3

# 40 files whose URI list is over GPUI's 4 KB X11 read.
thunar "$WORK/many" > /dev/null 2>&1 &
sleep 3
many_win=$(timeout 20 xdotool search --sync --onlyvisible --name '^many - Thunar$' | tail -1)
xdotool windowmove "$many_win" 0 30 windowsize "$many_win" 800 620
sleep 1
xdotool windowfocus --sync "$many_win" key --clearmodifiers ctrl+a
sleep 1
drag 238 140 1200 220 ""
wait_log "batch finished: 44 of 45 done, 1 failed" 240
shot 07b-forty-files

# Close while busy: a long file is measuring.
thunar "$WORK/long" > /dev/null 2>&1 &
sleep 3
long_win=$(timeout 20 xdotool search --sync --onlyvisible --name '^long - Thunar$' | tail -1)
xdotool windowmove "$long_win" 0 30 windowsize "$long_win" 800 620
sleep 2
xdotool mousemove 374 140 click 1
sleep 0.5
drag 374 140 1200 220 ""
wait_log 'queued ".*long take.flac"' 30
long_id=$(grep -o 'row [0-9]* queued ".*long take.flac"' "$OUT/app.log" | head -1 | awk '{print $2}')
wait_log "Measuring { id: JobId($long_id) }" 30
xdotool windowfocus --sync "$app_win"
sleep 0.5
xdotool key --clearmodifiers ctrl+q
wait_log "close requested, busy=1" 10
sleep 1
shot 08-close-prompt
xdotool key --clearmodifiers Escape
wait_log "close prompt answer=keep working" 10
sleep 2
kill -0 "$app" && log "app still running after Keep working"
shot 09-kept-working
# Right after Esc on the prompt: another drag (no pointer move first).
xdotool windowfocus --sync "$long_win"
xdotool mousemove 238 140 click 1
sleep 0.5
drag 238 140 1200 220 ""
wait_log 'queued ".*after prompt.wav"' 15
xdotool windowfocus --sync "$app_win"
xdotool key --clearmodifiers ctrl+q
sleep 1
xdotool key --clearmodifiers Return
wait_log "close prompt answer=cancel files and close" 10
wait_log "queue closed" 10
for _ in $(seq 1 40); do kill -0 "$app" 2>/dev/null || break; sleep 0.25; done
app_rc=0
if kill -0 "$app" 2>/dev/null; then app_rc=running; else wait "$app" || app_rc=$?; fi

# ---- checks -------------------------------------------------------------
echo "--- app log"; grep -v 'zbus\|MESA' "$OUT/app.log" || true
measure() { # prints the integrated loudness of $1
  "$FFMPEG" -hide_banner -nostdin -i "$1" -af loudnorm=print_format=json -f null - 2>&1 |
    python3 -c 'import sys,json; t=sys.stdin.read(); print(json.loads(t[t.rindex("{"):t.rindex("}") + 1])["input_i"])'
}
(cd "$dir" && sha256sum -c "$OUT/originals-before.txt") > "$OUT/originals-after.txt" 2>&1 || true
{
  for f in "$dir"/*_normalized.*; do echo "$(measure "$f") $(basename "$f")"; done
} > "$OUT/remeasured.txt"
cat "$OUT/remeasured.txt"
# GLib's file URIs leave RFC 3986 sub-delimiters such as ( ) & ' unescaped.
expected_uri=$(python3 -c 'import sys,urllib.parse; print("file://"+urllib.parse.quote(sys.argv[1], safe="/!$&()*+,;=:@'"'"'"))' \
  "$dir/tést 音楽 file (1)_normalized.wav")
settings=$WORK/config/loudnorm/settings.json
journal=$WORK/data/loudnorm/journal.json

echo "--- checks"
fail=0
check() { local name=$1; shift; if "$@"; then echo "PASS $name"; else echo "FAIL $name"; fail=1; fi; }
inlog() { grep -q -- "$1" "$OUT/app.log"; }
inlogF() { grep -qF -- "$1" "$OUT/app.log"; }
check "engine found in the package layout" grep -qE "engine ok: ffmpeg 9.1 at .*/usr/lib(exec)?/loudnorm/ffmpeg" "$OUT/app.log"
check "defaults note dismissal saved" grep -q '"defaults_note_dismissed": true' "$settings"
check "keys pressed before the first drag" inlog "settings closed"
check "7 paths delivered after the key presses" inlogF "drop: 7 paths"
for n in "tést 音楽 file (1).wav" "Ünïcödé — 日本語 mix.flac" "привет мир.ogg" \
         "space & quote's [x].mp3" "broken.wav" "notes.txt" "a folder"; do
  check "exact path: $n" inlogF "drop path=\"$dir/$n\" exists=true"
done
check "5 queued, 2 rejected" inlogF "added accepted=5 rejected=2 duplicates=0"
check "corrupt file: Can't read this file" \
  inlogF "failed kind=Unreadable message=\"Can't read this file\" detail=\"reading the file format failed"
check "4 done" test "$(grep -c " done before=.*output=\"$dir/" "$OUT/app.log")" = 4
check "summary 4 of 5 done, 1 failed" inlogF "batch finished: 4 of 5 done, 1 failed"
check "4 outputs next to the originals" test "$(ls "$dir"/*_normalized.* | wc -l)" = 4
check "40 long names: all 40 queued" inlogF "added accepted=40 rejected=0 duplicates=0"
check "40 long names: GPUI's cut list completed" inlog "X11 drop: GPUI read [0-9]* paths, the property holds 40"
check "40 long names: 40 outputs" test "$(ls "$WORK/many"/*_normalized.wav | wc -l)" = 40
check "drag right after Esc on the close prompt" inlog 'queued ".*after prompt.wav"'
check "outputs at -14 +-0.5 LU" python3 -c '
import sys
vals = [float(l.split()[0]) for l in open(sys.argv[1])]
sys.exit(0 if len(vals) == 4 and all(abs(v + 14) <= 0.5 for v in vals) else 1)' "$OUT/remeasured.txt"
check "originals unchanged" bash -c "! grep -v ': OK$' '$OUT/originals-after.txt'"
check "reveal logged" inlogF "reveal \"$dir/tést 音楽 file (1)_normalized.wav\""
check "file manager asked to select the exact file" grep -qF "string \"$expected_uri\"" "$OUT/dbus.log"
check "drop again: not queued twice" inlogF "added accepted=0 rejected=0 duplicates=1"
check "duplicates highlighted" inlog "Highlight { id: JobId("
check "close asked while busy" inlogF "close requested, busy=1"
check "asked again after the second drag" test "$(grep -c 'close requested, busy=[1-9]' "$OUT/app.log")" -ge 2
check "Keep working kept the app" inlogF "close prompt answer=keep working"
check "Cancel files and close" inlogF "close prompt answer=cancel files and close"
check "queue closed cleanly" inlogF "queue closed, clean=true"
check "app exited with 0" test "$app_rc" = 0
check "no partial files left" bash -c "! ls -A '$WORK/long' | grep -q partial"
check "no output for the cancelled file" test ! -e "$WORK/long/long take_normalized.flac"
check "journal has no leftovers" python3 -c '
import json, os, sys
j = json.load(open(sys.argv[1])) if os.path.exists(sys.argv[1]) else {}
sys.exit(0 if not j.get("temp_files") and not j.get("processes") else 1)' "$journal"
cp "$journal" "$OUT/journal-after.json" 2>/dev/null || true
exit $fail
