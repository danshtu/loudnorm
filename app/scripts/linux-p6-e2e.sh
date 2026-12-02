#!/usr/bin/env bash
# Handoff §7 on Linux with the real packaged app and real Thunar drags (P6),
# on Wayland (BACKEND=wayland, the primary target, D-21) or X11
# (BACKEND=x11, the fallback).
#
# Wayland: Xvfb runs a nested weston (x11 backend, desktop shell). Thunar
# and the app are Wayland clients; xdotool moves the X pointer over weston's
# window, which weston turns into Wayland pointer input, so a drag from
# Thunar into the app is a real wl_data_device drag. Weston places new
# windows itself; the script finds each one from a screenshot diff
# (e2e-find-window.py) and clicks relative to it.
# X11: Thunar and the app on Xvfb directly, placed with xdotool; a real
# XDND drag.
#
# One Thunar window is used throughout (Ctrl+L to change folders); the
# windows Reveal and Show log open are closed again (Ctrl+W).
#
# Checks (from the app's log, D-Bus and the files on disk):
#   launch check   format ELF, SHA-256 of the pinned build, test encode
#   §7 one file    copies next to the originals at -14 +-0.5 LU, originals
#                  untouched; corrupt file "Can't read this file", batch goes on
#   §7 names       non-Latin, spaces and punctuation, byte-exact paths
#   notification   "4 of 5 done, 1 failed" sent while the app is in the
#                  background (D-Bus org.freedesktop.Notifications)
#   §7 reveal      the file manager is asked to select the exact output
#   §7 twice       the same file dropped again is not queued again
#   §7 40 files    long Japanese names (over GPUI's 4 KB X11 read), correct
#                  summary, UI-thread stalls during the batch < 100 ms
#   Show log       Settings > Show log reveals logs/loudnorm.log
#   §7 read-only   a file in a read-only folder: "Can't write to output
#                  folder", before any processing
#   §7 long file   3-hour file: measuring shown, monotonic progress, Cancel
#                  all stops it within 1 s, no partial file
#   §7 force-quit  kill -9 mid-encode: ffmpeg gone, the next launch sweeps
#                  the partial file and runs clean
#   §7 settings    survive a restart; deleting settings.json restores the
#                  defaults (the note shows again)
#
# Usage: APPIMAGE=target/packages/loudnorm_0.1.0_x86_64.AppImage \
#        BACKEND=wayland app/scripts/linux-p6-e2e.sh
# LONG_SECS (default 10800) sets the long file's length. Needs (Arch names):
#   xorg-server-xvfb weston xdotool imagemagick thunar dunst
#   xdg-desktop-portal xdg-desktop-portal-gtk mesa vulkan-swrast
#   noto-fonts-cjk python. FIXTURES: `cargo xtask gen-fixtures` output.
#
# Everything happens in a temp dir: HOME, XDG config/data/cache/runtime dirs
# and a private D-Bus session. Only processes this script started are
# stopped, by PID.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
BACKEND=${BACKEND:-wayland}
OUT=${OUT:-$repo/target/e2e/p6-$BACKEND}
FIXTURES=${FIXTURES:-$repo/fixtures/generated}
LONG_SECS=${LONG_SECS:-10800}
DISP=${DISP:-:78}
mkdir -p "$OUT"
rm -f "$OUT"/*.png "$OUT"/*.log "$OUT"/*.txt "$OUT"/*.json

if [[ -z "${INNER:-}" ]]; then
  : "${APPIMAGE:?set APPIMAGE to the packaged .AppImage}"
  work=$(mktemp -d)
  mkdir -p "$work/home" "$work/config" "$work/cache" "$work/data" "$work/run"
  chmod 700 "$work/run"
  Xvfb "$DISP" -screen 0 1600x1000x24 -nolisten tcp > "$OUT/xvfb.log" 2>&1 &
  xvfb=$!
  trap 'kill $xvfb 2>/dev/null || true; chmod -R u+w "$work" 2>/dev/null; rm -rf "$work"' EXIT
  sleep 1
  rc=0
  # dbus-run-session ends its bus daemon when the inner script exits.
  INNER=1 WORK="$work" DISPLAY="$DISP" HOME="$work/home" XDG_CONFIG_HOME="$work/config" \
    XDG_CACHE_HOME="$work/cache" XDG_DATA_HOME="$work/data" XDG_RUNTIME_DIR="$work/run" \
    XDG_CURRENT_DESKTOP=gtk dbus-run-session -- "$0" "$@" || rc=$?
  exit $rc
fi

# ---- inside Xvfb + a private session bus ----------------------------------
unset WAYLAND_DISPLAY
pids=()
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  sleep 0.5
  for p in "${pids[@]}"; do kill -9 "$p" 2>/dev/null || true; done
}
trap cleanup EXIT
shot() { import -window root "$OUT/$1.png"; echo "screenshot $1.png"; }
log() { echo "[e2e $BACKEND] $*"; }
APPLOG=$OUT/app.log

# Window geometry, set once the windows exist: the app's content at
# (AX, AY), AW x AH; Thunar's frame at (TX, TY), TW x TH, its first icon
# row TDY below that. App controls are placed relative to the content's
# edges (the layout anchors them there):
#   note x            (AW - 39, 65)       Reveal, third row (AW - 92, 311)
#   Cancel all        (AW - 367, 144)     Clear completed   (AW - 253, 144)
#   Show log          ((AW - 600) / 2 + 63, AH - 66), settings scrolled down
AX=0 AY=0 AW=0 AH=0 TX=0 TY=0 TW=0 TH=0 TDY=0
FIND=$repo/app/scripts/e2e-find-window.py

(cd "$WORK" && "$APPIMAGE" --appimage-extract > /dev/null)
APP=$WORK/squashfs-root/AppRun
FFMPEG=$WORK/squashfs-root/usr/libexec/loudnorm/ffmpeg
test -x "$FFMPEG"
SETTINGS=$XDG_CONFIG_HOME/loudnorm/settings.json
DATA=$XDG_DATA_HOME/loudnorm

# ---- test files --------------------------------------------------------------
dir=$WORK/drop
mkdir -p "$dir" "$WORK/long" "$WORK/fq" "$WORK/many" "$WORK/ro"
cp "$FIXTURES/ebu3341-1k-stereo-23dbfs.wav" "$dir/tést 音楽 file (1).wav"
cp "$FIXTURES/pink.flac" "$dir/Ünïcödé — 日本語 mix.flac"
cp "$FIXTURES/pink.ogg" "$dir/привет мир.ogg"
cp "$FIXTURES/pink.mp3" "$dir/space & quote's [x].mp3"
head -c 300000 /dev/urandom > "$dir/broken.wav"
echo "not audio" > "$dir/notes.txt"
mkdir "$dir/a folder"
"$FFMPEG" -hide_banner -loglevel error -f lavfi -i "sine=frequency=440:duration=$LONG_SECS" \
  -ac 1 -ar 22050 -c:a flac "$WORK/long/long take.flac"
"$FFMPEG" -hide_banner -loglevel error -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=600" \
  -ac 2 -af volume=-12dB -c:a libmp3lame -b:a 128k "$WORK/fq/force quit 強制終了.mp3"
"$FFMPEG" -hide_banner -loglevel error -f lavfi -i "sine=frequency=1000:duration=20" \
  -ac 1 -ar 22050 "$WORK/short.wav"
for i in $(seq -w 1 40); do
  cp "$WORK/short.wav" "$WORK/many/とても長い日本語のファイル名を持つテスト用の音声ファイル番号$i.wav"
done
cp "$FIXTURES/ebu3341-1k-stereo-23dbfs.wav" "$WORK/ro/read only source.wav"
chmod 555 "$WORK/ro"
(cd "$dir" && sha256sum -- *.wav *.flac *.ogg *.mp3) > "$OUT/originals-before.txt"
log "test dir: $dir"

# ---- session services ----------------------------------------------------------
/usr/lib/xdg-desktop-portal-gtk > "$OUT/portal-gtk.log" 2>&1 &
pids+=($!)
sleep 1
/usr/lib/xdg-desktop-portal > "$OUT/portal.log" 2>&1 &
pids+=($!)
# Notifications at the bottom of the screen, below the windows, gone soon.
mkdir -p "$XDG_CONFIG_HOME/dunst"
printf '[global]\norigin = bottom-left\noffset = (10, 10)\n[urgency_normal]\ntimeout = 4\n' \
  > "$XDG_CONFIG_HOME/dunst/dunstrc"
dunst > "$OUT/dunst.log" 2>&1 &
pids+=($!)
dbus-monitor --session \
  "interface='org.freedesktop.FileManager1'" \
  "interface='org.freedesktop.portal.OpenURI'" \
  "interface='org.freedesktop.Notifications',member='Notify'" > "$OUT/dbus.log" 2>&1 &
pids+=($!)

if [[ $BACKEND == wayland ]]; then
  printf '[core]\nidle-time=0\n[shell]\npanel-position=none\nbackground-color=0xff303030\n' \
    > "$WORK/weston.ini"
  weston --backend=x11 --renderer=pixman --width=1600 --height=870 --socket=wayland-e2e \
    -c "$WORK/weston.ini" > "$OUT/weston.log" 2>&1 &
  pids+=($!)
  for _ in $(seq 1 40); do
    grep -q 'window id' "$OUT/weston.log" && break
    sleep 0.25
  done
  WW=$(grep -o 'window id [0-9]*' "$OUT/weston.log" | awk '{print $3}' | head -1)
  xdotool windowmove "$WW" 0 30
  export WAYLAND_DISPLAY=wayland-e2e
  sleep 2
  log "$(weston --version): window $WW at (0, 30), desktop shell"
fi

wait_log() { # PATTERN TIMEOUT_S: waits for a line in the app log
  local i
  for i in $(seq 1 $(($2 * 4))); do
    grep -q -- "$1" "$APPLOG" 2>/dev/null && return 0
    sleep 0.25
  done
  echo "timed out waiting for /$1/"
  return 1
}

app=""
# Starts the app; with PLACE=1 also finds (Wayland) or places (X11) its
# window and sets AX AY AW AH.
start_app() {
  [[ ${PLACE:-0} == 1 && $BACKEND == wayland ]] && import -window root "$WORK/before-app.png"
  if [[ $BACKEND == wayland ]]; then
    env -u DISPLAY LOUDNORM_LOG=debug "$APP" >> "$APPLOG" 2>&1 &
  else
    LOUDNORM_LOG=debug "$APP" >> "$APPLOG" 2>&1 &
  fi
  app=$!
  pids+=("$app")
  wait_log "engine launch check" 30
  sleep 2
  [[ ${PLACE:-0} == 1 ]] || return 0
  if [[ $BACKEND == x11 ]]; then
    app_win=$(timeout 20 xdotool search --sync --name '^Loudnorm$' | head -1)
    xdotool windowmove "$app_win" 820 30 windowsize "$app_win" 760 640
    AX=820 AY=30 AW=760 AH=640
    sleep 1
  else
    import -window root "$WORK/after-app.png"
    read -r AX AY AW AH <<< "$(python3 "$FIND" "$WORK/before-app.png" "$WORK/after-app.png" "$TX" "$TY" "$TW" "$TH")"
    log "app window found at ($AX, $AY), ${AW}x${AH}"
    # GPUI draws 720 x 600 of content in a 760 x 640 window (shadow).
    AW=720 AH=600
  fi
}
# The loudnorm process itself (AppRun may be a wrapper).
app_pid() {
  if readlink "/proc/$app/exe" | grep -q '/usr/bin/loudnorm$'; then echo "$app"; else
    pgrep -P "$app" | head -1
  fi
}

th_win=""
start_thunar() { # DIR: the one Thunar window, found or placed
  [[ $BACKEND == wayland ]] && import -window root "$WORK/before-thunar.png"
  GDK_BACKEND=$([[ $BACKEND == wayland ]] && echo wayland || echo x11) thunar "$1" > /dev/null 2>&1 &
  pids+=($!)
  sleep 4
  if [[ $BACKEND == x11 ]]; then
    th_win=$(timeout 20 xdotool search --sync --onlyvisible --class 'Thunar' | tail -1)
    xdotool windowmove "$th_win" 0 30 windowsize "$th_win" 800 620
    TX=0 TY=30 TW=800 TH=620 TDY=110
    sleep 1
  else
    import -window root "$WORK/after-thunar.png"
    read -r TX TY TW TH <<< "$(python3 "$FIND" "$WORK/before-thunar.png" "$WORK/after-thunar.png")"
    TDY=144 # under the header bar (client-side decorations)
    log "Thunar window found at ($TX, $TY), ${TW}x${TH}"
  fi
}
# Points inside Thunar: the Nth icon of the first row.
th_item() { echo $((TX + 239 + ($1 - 1) * 136)) $((TY + TDY)); }
focus_app() {
  if [[ $BACKEND == x11 ]]; then xdotool windowfocus --sync "$app_win"; else
    # The title bar's empty middle: raises and activates the app.
    xdotool mousemove $((AX + AW / 3)) $((AY + 16)) click 1
  fi
  sleep 0.4
}
focus_thunar() {
  if [[ $BACKEND == x11 ]]; then xdotool windowraise "$th_win" windowfocus --sync "$th_win"; else
    # The status bar: activates Thunar without changing its selection.
    xdotool mousemove $((TX + TW - 60)) $((TY + TH - 12)) click 1
  fi
  sleep 0.4
}
thunar_go() { # DIR: the Thunar window shows DIR
  focus_thunar
  xdotool key --clearmodifiers ctrl+l
  sleep 0.3
  xdotool type --delay 5 "$1"
  xdotool key Return
  sleep 1.5
}
select_all_in_thunar() {
  focus_thunar
  xdotool key --clearmodifiers ctrl+a
  sleep 1
}
close_new_thunar_window() { # the one Reveal or Show log opened
  if [[ $BACKEND == x11 ]]; then
    # No window manager: the new window has no focus; close each one.
    for w in $(xdotool search --onlyvisible --class Thunar); do
      [[ $w == "$th_win" ]] || xdotool windowfocus --sync "$w" key --clearmodifiers ctrl+w
    done
  else
    xdotool key --clearmodifiers ctrl+w # it has the focus
  fi
  sleep 1
}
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
count_log() { grep -c -- "$1" "$APPLOG" || true; }

# ---- run 1: the flow ---------------------------------------------------------------
start_thunar "$dir"
PLACE=1 start_app
shot 00-launch
read -r I1X I1Y <<< "$(th_item 1)"
read -r I2X I2Y <<< "$(th_item 2)"
DROPX=$((AX + AW / 2 - 100)) DROPY=$((AY + AH / 2 + 60))

# The one-time note: dismiss it (it must stay dismissed after a restart).
xdotool mousemove $((AX + AW - 39)) $((AY + 65)) click 1
sleep 1.5

# Seven items: four audio files, a corrupt one, a text file and a folder.
select_all_in_thunar
drag "$I1X" "$I1Y" "$DROPX" "$DROPY" 01-drag-hover
sleep 1
shot 02-dropped
# The app stays in the background while the batch runs.
focus_thunar
wait_log "batch finished: 4 of 5 done, 1 failed" 120
sleep 1
shot 03-batch-finished
sleep 10 # the drop notice goes away

# Reveal the WAV's output (third row).
focus_app
xdotool mousemove $((AX + AW - 92)) $((AY + 311)) click 1
sleep 4
shot 04-reveal
close_new_thunar_window

# The same file again (the second icon: broken.wav).
focus_thunar
xdotool mousemove "$I2X" "$I2Y" click 1
sleep 0.5
drag "$I2X" "$I2Y" "$DROPX" "$((AY + 200))" ""
sleep 0.6
shot 05-duplicate-highlighted
sleep 2

# 40 long Japanese names (11 KB of URI list).
thunar_go "$WORK/many"
select_all_in_thunar
drag "$I1X" "$I1Y" "$DROPX" "$((AY + 200))" ""
focus_thunar
wait_log "batch finished: 44 of 45 done, 1 failed" 240
shot 06-forty-files

# Settings > Show log.
focus_app
xdotool key --clearmodifiers ctrl+comma
wait_log "settings opened" 5
xdotool mousemove $((AX + AW / 2)) $((AY + AH / 2))
for _ in $(seq 1 12); do xdotool click 5; sleep 0.05; done
sleep 1
shot 07-settings-bottom
xdotool mousemove $((AX + (AW - 600) / 2 + 63)) $((AY + AH - 66)) click 1
wait_log "show log" 5
sleep 3
shot 08-show-log
close_new_thunar_window
focus_app
xdotool key --clearmodifiers Escape
wait_log "settings closed" 5

# A read-only folder: the copy would go next to the original, which cannot
# be written. Reported before any processing (no measuring, no encode).
thunar_go "$WORK/ro"
focus_thunar
xdotool mousemove "$I1X" "$I1Y" click 1
sleep 0.5
drag "$I1X" "$I1Y" "$DROPX" "$((AY + 200))" ""
wait_log 'queued ".*read only source.wav"' 30
ro_id=$(grep -o 'row [0-9]* queued ".*read only source.wav"' "$APPLOG" | head -1 | awk '{print $2}')
wait_log "row $ro_id failed" 30
sleep 1
focus_app
shot 08b-read-only-folder

# Clear the finished rows, then the long file.
xdotool mousemove $((AX + AW - 253)) $((AY + 144)) click 1
wait_log "clear completed" 5
thunar_go "$WORK/long"
focus_thunar
xdotool mousemove "$I1X" "$I1Y" click 1
sleep 0.5
drag "$I1X" "$I1Y" "$DROPX" "$((AY + 200))" ""
wait_log 'queued ".*long take.flac"' 30
long_id=$(grep -o 'row [0-9]* queued ".*long take.flac"' "$APPLOG" | head -1 | awk '{print $2}')
wait_log "Measuring { id: JobId($long_id) }" 30
sleep 20
shot 09-long-measuring
wait_log "row $long_id normalizing [2-9][0-9]\." $((LONG_SECS / 20 + 120))
focus_app
shot 10-long-normalizing
xdotool mousemove $((AX + AW - 367)) $((AY + 144)) click 1
wait_log "Cancelled { id: JobId($long_id) }" 10
sleep 1
shot 11-long-cancelled

# Force-quit mid-encode.
thunar_go "$WORK/fq"
focus_thunar
xdotool mousemove "$I1X" "$I1Y" click 1
sleep 0.5
drag "$I1X" "$I1Y" "$DROPX" "$((AY + 200))" ""
wait_log 'queued ".*force quit' 30
fq_id=$(grep -o 'row [0-9]* queued ".*force quit' "$APPLOG" | head -1 | awk '{print $2}')
wait_log "row $fq_id normalizing [1-9]" 120
ls -A "$WORK/fq" > "$OUT/fq-before-kill.txt"
fq_ffmpeg=$(ps -eo pid=,args= | grep -F "$FFMPEG" | grep -F "$WORK/fq/" | awk '{print $1}' | head -1)
pid=$(app_pid)
log "kill -9 app $pid (ffmpeg $fq_ffmpeg)"
kill -9 "$pid"
sleep 2
ffmpeg_after_kill=$(kill -0 "$fq_ffmpeg" 2>/dev/null && echo alive || echo gone)
ls -A "$WORK/fq" > "$OUT/fq-after-kill.txt"
cp "$DATA/journal.json" "$OUT/journal-after-kill.json" 2>/dev/null || true
echo "=== relaunch after kill -9" >> "$APPLOG"

# ---- run 2: next launch after the force-quit -----------------------------------------
# (A new window gets the keyboard focus; no clicks needed.)
start_app
shot 12-relaunched
ls -A "$WORK/fq" > "$OUT/fq-after-relaunch.txt"
if [[ $BACKEND == x11 ]]; then
  app_win=$(timeout 20 xdotool search --sync --name '^Loudnorm$' | head -1)
  focus_app
fi
xdotool key --clearmodifiers ctrl+q
for _ in $(seq 1 40); do kill -0 "$app" 2>/dev/null || break; sleep 0.25; done

# ---- run 3: settings deleted ---------------------------------------------------------
cp "$SETTINGS" "$OUT/settings-before-delete.json"
rm "$SETTINGS"
echo "=== relaunch without settings.json" >> "$APPLOG"
start_app
shot 13-defaults-again
if [[ $BACKEND == x11 ]]; then
  app_win=$(timeout 20 xdotool search --sync --name '^Loudnorm$' | head -1)
  focus_app
fi
xdotool key --clearmodifiers ctrl+q
for _ in $(seq 1 40); do kill -0 "$app" 2>/dev/null || break; sleep 0.25; done

# ---- checks -----------------------------------------------------------------------------
measure() { # prints the integrated loudness of $1
  "$FFMPEG" -hide_banner -nostdin -i "$1" -af loudnorm=print_format=json -f null - 2>&1 |
    python3 -c 'import sys,json; t=sys.stdin.read(); print(json.loads(t[t.rindex("{"):t.rindex("}") + 1])["input_i"])'
}
(cd "$dir" && sha256sum -c "$OUT/originals-before.txt") > "$OUT/originals-after.txt" 2>&1 || true
for f in "$dir"/*_normalized.*; do echo "$(measure "$f") $(basename "$f")"; done > "$OUT/remeasured.txt"
expected_uri=$(python3 -c 'import sys,urllib.parse; print("file://"+urllib.parse.quote(sys.argv[1], safe="/!$&()*+,;=:@'"'"'"))' \
  "$dir/tést 音楽 file (1)_normalized.wav")
log_uri=$(python3 -c 'import sys,urllib.parse; print("file://"+urllib.parse.quote(sys.argv[1], safe="/!$&()*+,;=:@'"'"'"))' \
  "$DATA/logs/loudnorm.log")
grep -h -E 'longest stall' "$APPLOG" > "$OUT/ui-latency.txt" || true
grep -E "row $long_id normalizing" "$APPLOG" | sed -E 's/.* normalizing ([0-9.]+)%.*/\1/' > "$OUT/long-progress.txt" || true
ts() { # microsecond timestamp of the first line matching $1
  grep -m1 -- "$1" "$APPLOG" | python3 -c 'import sys,datetime; t=sys.stdin.read().split()[0]; print(int(datetime.datetime.fromisoformat(t.replace("Z","+00:00")).timestamp()*1e6))'
}
cancel_us=$(( $(ts "Cancelled { id: JobId($long_id) }") - $(ts "cancel all") ))
measuring_s=$(( ($(ts "row $long_id normalizing") - $(ts "Measuring { id: JobId($long_id) }")) / 1000000 ))
echo "long file ${LONG_SECS}s: measured in ${measuring_s}s; $(wc -l < "$OUT/long-progress.txt") progress lines; cancel took ${cancel_us} us" | tee "$OUT/long-file.txt"

echo "--- checks"
fail=0
check() { local name=$1; shift; if "$@"; then echo "PASS $name"; else echo "FAIL $name"; fail=1; fi; }
inlog() { grep -q -- "$1" "$APPLOG"; }
inlogF() { grep -qF -- "$1" "$APPLOG"; }
check "backend is $BACKEND" inlog "STARTUP backend=$BACKEND"
check "launch check: ELF, pinned SHA-256, test encode" \
  inlog "engine launch check: format ffmpeg=ELF ffprobe=ELF; SHA-256 matches the pinned x86_64-unknown-linux-gnu build; test encode ok"
check "log file in the data dir" test -s "$DATA/logs/loudnorm.log"
check "log file has the startup line" grep -q "Loudnorm 0.1.0 on " "$DATA/logs/loudnorm.log"
check "7 paths delivered" inlogF "drop: 7 paths"
for n in "tést 音楽 file (1).wav" "Ünïcödé — 日本語 mix.flac" "привет мир.ogg" \
         "space & quote's [x].mp3" "broken.wav" "notes.txt" "a folder"; do
  check "exact path: $n" inlogF "drop path=\"$dir/$n\" exists=true"
done
check "5 queued, 2 rejected" inlogF "added accepted=5 rejected=2 duplicates=0"
check "corrupt file: Can't read this file" inlogF "failed kind=Unreadable message=\"Can't read this file\""
check "summary 4 of 5 done, 1 failed" inlogF "batch finished: 4 of 5 done, 1 failed"
check "4 outputs next to the originals" test "$(ls "$dir"/*_normalized.* | wc -l)" = 4
check "outputs at -14 +-0.5 LU" python3 -c '
import sys
vals = [float(l.split()[0]) for l in open(sys.argv[1])]
sys.exit(0 if len(vals) == 4 and all(abs(v + 14) <= 0.5 for v in vals) else 1)' "$OUT/remeasured.txt"
check "originals unchanged" bash -c "! grep -v ': OK$' '$OUT/originals-after.txt'"
check "notification sent in the background" inlogF "notification: Loudnorm: 4 of 5 done, 1 failed"
check "notification reached D-Bus" grep -qF 'string "4 of 5 done, 1 failed"' "$OUT/dbus.log"
check "reveal asks for the exact file" grep -qF "string \"$expected_uri\"" "$OUT/dbus.log"
check "drop again: not queued twice" inlogF "added accepted=0 rejected=0 duplicates=1"
check "duplicate highlighted" inlog "Highlight { id: JobId("
check "40 long names: all queued" inlogF "added accepted=40 rejected=0 duplicates=0"
check "40 long names: 40 outputs" test "$(ls "$WORK/many"/*_normalized.wav | wc -l)" = 40
check "40 files: summary 44 of 45 done, 1 failed" inlogF "batch finished: 44 of 45 done, 1 failed"
check "UI never stalled 100 ms during a batch" bash -c "! grep -E 'longest stall ([0-9]{4,}|[1-9][0-9]{2}) ms' '$OUT/ui-latency.txt' && test -s '$OUT/ui-latency.txt'"
check "Show log reveals loudnorm.log" grep -qF "string \"$log_uri\"" "$OUT/dbus.log"
check "read-only folder: Can't write to output folder" \
  inlogF "row $ro_id failed kind=OutputNotWritable message=\"Can't write to output folder\""
check "read-only folder: reported before processing" \
  bash -c "! grep -q 'row $ro_id normalizing' '$APPLOG' && ! ls -A '$WORK/ro' | grep -q normalized"
check "long file: progress >= 20 distinct values" test "$(sort -u "$OUT/long-progress.txt" | wc -l)" -ge 20
# Logged to 0.1 %; the queue's own values rise strictly (core tests).
check "long file: progress never goes down" python3 -c '
import sys
v = [float(l) for l in open(sys.argv[1]) if l.strip()]
sys.exit(0 if v and all(b >= a for a, b in zip(v, v[1:])) and v[-1] > v[0] else 1)' "$OUT/long-progress.txt"
check "long file: cancelled within 1 s" test "$cancel_us" -lt 1000000
check "long file: no partial, no output" bash -c "test \"\$(ls -A '$WORK/long')\" = 'long take.flac'"
check "force-quit: a partial file existed" grep -q '\.partial\.' "$OUT/fq-before-kill.txt"
check "force-quit: ffmpeg died with the app" test "$ffmpeg_after_kill" = gone
check "force-quit: next launch swept the partial" inlog "swept killed=.* deleted=\[\".*force quit.*partial"
check "force-quit: no partial file after relaunch" bash -c "! grep -q partial '$OUT/fq-after-relaunch.txt'"
check "force-quit: journal empty after relaunch" bash -c "! test -s '$DATA/journal.json' || ! grep -q partial '$DATA/journal.json'"
check "settings survived the restart" bash -c "grep 'settings loaded' '$APPLOG' | sed -n 2p | grep -q 'defaults_note_dismissed: true'"
check "deleted settings: defaults again" bash -c "grep 'settings loaded' '$APPLOG' | tail -1 | grep -q 'defaults_note_dismissed: false'"
check "app quit cleanly" bash -c "! kill -0 $app 2>/dev/null"
exit $fail
