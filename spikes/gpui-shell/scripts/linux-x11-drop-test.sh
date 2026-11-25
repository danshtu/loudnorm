#!/usr/bin/env bash
# Real file-manager drag-and-drop test on X11, no GPU.
#
# Starts Xvfb, a private D-Bus session, a notification daemon (dunst), the
# Thunar file manager and the spike app. xdotool then drags the test files from
# Thunar's window into the app's window with the X pointer, so the app receives
# a real XDND drop from a real file manager: no synthetic GPUI events.
#
# The app logs every DROP path with exists=/is_file=, and dbus-monitor records
# the Notify call. The script checks them, then saves screenshots and logs to
# $OUT (default target/spike-out/local).
#
# Side effects stay in a temp dir: the test files, and XDG_CONFIG/CACHE/DATA
# homes for Thunar, dunst and the app (so ~/.config/Thunar, dconf, recent
# files and caches are never written). Everything is removed on exit.
#
# Needs: xorg-server-xvfb xdotool imagemagick thunar dunst mesa vulkan-swrast
#        noto-fonts-cjk (Arch package names).
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
BIN=${BIN:-$here/target/release/loudnorm-gpui-spike}
OUT=${OUT:-$here/target/spike-out/local}
DISP=${DISP:-:77}
mkdir -p "$OUT"
rm -f "$OUT"/*.png "$OUT"/*.log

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
    dbus-run-session -- "$0" "$@" || rc=$?
  exit $rc
fi

# ---- inside Xvfb + private session bus ------------------------------------
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT

shot() { import -window root "$OUT/$1.png"; echo "screenshot $1.png"; }

dir=$WORK/loudnorm-drop
mkdir -p "$dir"
names=("tést 音楽 file (1).wav" "Ünïcödé — 日本語 mix.flac" "привет мир.ogg"
       "space & quote's [x].mp3" "broken.wav" "notes.txt")
for n in "${names[@]}"; do printf 'x' > "$dir/$n"; done
mkdir "$dir/a folder"
echo "test dir: $dir"

dbus-monitor --session \
  "interface='org.freedesktop.Notifications',member='Notify'" \
  "interface='org.freedesktop.FileManager1'" \
  "interface='org.freedesktop.portal.OpenURI'" > "$OUT/dbus.log" 2>&1 &
pids+=($!)
dunst > "$OUT/dunst.log" 2>&1 &
pids+=($!)

"$BIN" > "$OUT/app.log" 2>&1 &
app=$!
pids+=($app)
app_win=$(timeout 20 xdotool search --sync --name '^Loudnorm GPUI Spike$' | head -1)
xdotool windowmove "$app_win" 760 40
sleep 2

thunar "$dir" > "$OUT/thunar.log" 2>&1 &
pids+=($!)
th_win=$(timeout 20 xdotool search --sync --onlyvisible --class 'Thunar' | tail -1)
xdotool windowmove "$th_win" 0 40 windowsize "$th_win" 720 600
sleep 3
shot 00-start

# Select every item in Thunar (the 5 audio files, notes.txt and the folder).
xdotool windowfocus --sync "$th_win" key --clearmodifiers ctrl+a
sleep 1

# Drag from the first icon into the app window with the real pointer.
# Icon coordinates come from the screenshot of Thunar's icon view at 720x600.
FROM_X=${FROM_X:-373} FROM_Y=${FROM_Y:-150}
TO_X=${TO_X:-1140} TO_Y=${TO_Y:-300}
xdotool mousemove "$FROM_X" "$FROM_Y" sleep 0.3 mousedown 1
for i in $(seq 1 30); do
  x=$(( FROM_X + (TO_X - FROM_X) * i / 30 ))
  y=$(( FROM_Y + (TO_Y - FROM_Y) * i / 30 ))
  xdotool mousemove "$x" "$y"
  sleep 0.05
done
sleep 1
shot 01-hover
xdotool mouseup 1
sleep 1
shot 02-dropped

# Leave focus on Thunar so the app window is not active when the batch ends.
xdotool windowfocus "$th_win"
sleep 14
shot 03-finished

echo "--- app log"; cat "$OUT/app.log"
echo "--- checks"
fail=0
check() { local name=$1; shift; if "$@"; then echo "PASS $name"; else echo "FAIL $name"; fail=1; fi; }
inlog() { grep -q -- "$1" "$OUT/app.log"; }
inlogF() { grep -qF -- "$1" "$OUT/app.log"; }
check "hover seen" inlog '^HOVER paths='
check "7 paths delivered" inlog '^DROP count=7'
for n in "${names[@]}" "a folder"; do
  check "exact path: $n" inlogF "DROP path=\"$dir/$n\" exists=true"
done
check "5 added, 2 rejected (folder, txt)" inlogF 'DROP added=5 duplicates=0 rejected=2'
check "batch finished unfocused" inlog 'BATCH finished .*window_active=false'
check "only broken.wav failed" inlogF 'summary="4 of 5 done, 1 failed"'
check "notification via GPUI" inlog '^NOTIFY via=gpui'
check "Notify on D-Bus" grep -q 'member=Notify' "$OUT/dbus.log"
exit $fail
