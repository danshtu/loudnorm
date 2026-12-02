#!/usr/bin/env bash
# Startup guard on Linux (ported from the GPUI spike): each broken
# environment must end in a clear message and a known exit code, never a
# panic or a hang.
#
#   A  no display server at all             -> exit 2
#   B  WAYLAND_DISPLAY names no socket      -> exit 2
#   C  Wayland compositor without wl_seat   -> exit 2
#   D  same, but X11 is available           -> falls back to X11, runs, exit 0
#   E  no Vulkan and no EGL driver          -> exit 3 (GPUI alone would hang)
#
# Needs: Xvfb, weston. Usage: BIN=path/to/loudnorm OUT=dir script
# The app runs with throwaway XDG config/data/cache dirs.
set -uo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
BIN=${BIN:-$repo/target/release/loudnorm}
OUT=${OUT:-$repo/target/e2e/guard}
mkdir -p "$OUT"
work=$(mktemp -d)
pids=()
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  rm -rf "$work"
}
trap cleanup EXIT

export XDG_RUNTIME_DIR=$work/run XDG_CONFIG_HOME=$work/config \
  XDG_DATA_HOME=$work/data XDG_CACHE_HOME=$work/cache
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset WAYLAND_SOCKET
fail=0

# run NAME EXPECTED_EXIT GREP [env/args...]: runs the app with a 40 s timeout.
run() {
  local name=$1 want=$2 pattern=$3; shift 3
  local log=$OUT/guard-$name.log rc=0
  env -u WAYLAND_DISPLAY -u DISPLAY LOUDNORM_NO_WATCHDOG=1 "$@" timeout 40 "$BIN" --exit-after 5 \
    > "$log" 2>&1 || rc=$?
  if [[ $rc == "$want" ]] && grep -q -- "$pattern" "$log"; then
    echo "PASS $name exit=$rc: $(grep -m1 -- "$pattern" "$log" | cut -c1-160)"
  else
    echo "FAIL $name exit=$rc (want $want, /$pattern/)"; sed 's/^/    /' "$log" | tail -8
    fail=1
  fi
}

run A-no-display 2 'STARTUP_FAILED code=2 no display server'
run B-no-wayland-socket 2 'STARTUP_FAILED code=2 the Wayland compositor is unusable (cannot connect' \
  WAYLAND_DISPLAY=does-not-exist

weston --backend=headless --renderer=pixman --socket=noseat --idle-time=0 \
  > "$OUT/guard-weston-noseat.log" 2>&1 &
pids+=($!)
Xvfb :87 -screen 0 1024x768x24 -nolisten tcp > "$OUT/guard-xvfb.log" 2>&1 &
pids+=($!)
sleep 3

run C-wayland-no-seat 2 'compositor does not provide wl_seat' WAYLAND_DISPLAY=noseat
run D-fallback-to-x11 0 'STARTUP backend=x11 fallback' WAYLAND_DISPLAY=noseat DISPLAY=:87
grep -q 'first frame after' "$OUT/guard-D-fallback-to-x11.log" ||
  { echo "FAIL D drew no frame"; fail=1; }
# No Vulkan ICD and no EGL vendor: wgpu finds no adapter for the surface.
run E-no-gpu-driver 3 'STARTUP_FAILED code=3 could not open a window' \
  DISPLAY=:87 VK_ICD_FILENAMES=/dev/null VK_DRIVER_FILES=/dev/null \
  __EGL_VENDOR_LIBRARY_FILENAMES=/dev/null

exit $fail
