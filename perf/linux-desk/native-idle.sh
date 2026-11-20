#!/bin/sh
# Idle accounting for the Desk process, not the compositor or the display.
set -eu
program=${1:-target/release/linux_capture}
out=${2:-/tmp/ev-desk-native-idle}
: "${DISPLAY:?run from an X11 desktop}"
test -x "$program"
mkdir "$out"
export SDL_VIDEODRIVER=x11 EV_LINUX_SDL=1 EV_LINUX_DIRECT_EGL=1
export EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_X11_FD_WAKE=1 EV_LINUX_ATLAS_PAGE=512
export EV_LINUX_SDL_MEASURE=1 EV_LINUX_SDL_NO_START_CAPTURE=1 EV_LINUX_X11_REPORT_BINDING=1
export EV_LINUX_SDL_LIVE_MS=48000 EV_LINUX_CAPTURE_HEIGHT=800 EV_LINUX_CAPTURE_SCALE=1
unset EV_LINUX_SDL_REPLAY_COUNT EV_LINUX_SDL_REPLAY_US EV_LINUX_SDL_TRACE
unset EV_LINUX_GRAPHICS_PAUSE_US EV_LINUX_X11_FENCE_ONLY EV_LINUX_X11_SWAP_FIRST
: >"$out/app.log"
"$program" "$out/history.png" changes-history dark 1200 >"$out/app.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
i=0
until grep -q 'SDL accepted final swap' "$out/app.log"; do
    test "$i" -lt 300
    kill -0 "$pid"
    sleep .02
    i=$((i + 1))
done
python3 - "$pid" >"$out/idle.txt" <<'PY'
import os
from pathlib import Path
import sys
import time

proc = Path("/proc") / sys.argv[1]
def sample():
    stamp = time.monotonic_ns()
    fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
    details = dict(row.split(":", 1) for row in (proc / "status").read_text().splitlines() if ":" in row)
    return stamp, int(fields[11]) + int(fields[12]), details["VmRSS"].strip(), details["Threads"].strip()

time.sleep(5)
start = sample()
time.sleep(38)
end = sample()
hz = os.sysconf("SC_CLK_TCK")
ticks = end[1] - start[1]
print(f"warm interval: {(end[0] - start[0]) / 1e9:.3f}s")
print(f"process user + system: {ticks} ticks at {hz} ticks/s ({ticks / hz:.3f}s)")
print(f"process VmRSS: {start[2]} -> {end[2]}; threads: {start[3]} -> {end[3]}")
print("Zero ticks is below the accounting resolution, not a proof of exactly zero CPU.")
PY
wait "$pid"
trap - EXIT
cat "$out/idle.txt"
grep '^SDL live:' "$out/app.log"
