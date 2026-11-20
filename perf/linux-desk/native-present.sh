#!/bin/sh
set -eu
# Run from the repo root, in the native desktop session.
out=${1:-/tmp/ev-desk-present}
program=${2:-target/release/linux_capture}
script=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mkdir -p "$out"
export SDL_VIDEODRIVER=x11 EV_LINUX_X11_FD_WAKE=1 EV_LINUX_X11_PRESENT_TRACE=1
export EV_LINUX_DIRECT_EGL=1 EV_LINUX_SDL=1 EV_LINUX_GRAPHICS_WORKER=1
export EV_LINUX_SDL_REPLAY_COUNT=240 EV_LINUX_SDL_REPLAY_US=8333
export EV_LINUX_SDL_LIVE_MS=5000 EV_LINUX_PREPARE_WORKERS=2
unset EV_LINUX_X11_SWAP_FIRST EV_LINUX_X11_FENCE_HITS
: >"$out/app.log"
"$program" "$out/app.png" feed dark 1200 >"$out/app.log" 2>&1 &
app=$!
trap 'kill "$app" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do
  xid=$(sed -n 's/^X11 lab drawable=//p' "$out/app.log" |head -1)
  if [ -n "$xid" ]; then break; fi
  kill -0 "$app"
  sleep .02
done
test -n "${xid:-}"
python3 "$script/x11-present.py" "$xid" --seconds 3.7 >"$out/sidecar.log" 2>&1
wait "$app"
trap - EXIT
