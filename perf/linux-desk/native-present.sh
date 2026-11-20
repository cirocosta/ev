#!/bin/sh
set -eu
# Run from the repo root, in the native desktop session.
out=${1:-/tmp/ev-desk-present}
program=${2:-target/release/linux_capture}
script=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mkdir -p "$out"
run=$(mktemp -d "$out/observer.XXXXXX")
export SDL_VIDEODRIVER=x11 EV_LINUX_X11_FD_WAKE=1 EV_LINUX_X11_PRESENT_TRACE=1
export EV_LINUX_DIRECT_EGL=1 EV_LINUX_SDL=1 EV_LINUX_GRAPHICS_WORKER=1
export EV_LINUX_SDL_REPLAY_COUNT=240 EV_LINUX_SDL_REPLAY_US=8333
export EV_LINUX_SDL_LIVE_MS=5000 EV_LINUX_PREPARE_WORKERS=2
export EV_LINUX_SDL_NO_START_CAPTURE=1
export EV_LINUX_X11_OBSERVER_DIR="$run" EV_LINUX_SDL_TRACE="$run/trace.json"
unset EV_LINUX_X11_SWAP_FIRST EV_LINUX_X11_FENCE_HITS
: >"$run/app.log"
"$program" "$run/unused.png" feed dark 1200 >"$run/app.log" 2>&1 &
app=$!
trap 'kill "$app" 2>/dev/null || true' EXIT
for i in $(seq 1 500); do
  xid=$(sed -n 's/^X11 lab drawable=//p' "$run/app.log" | head -1)
  if [ -n "$xid" ]; then break; fi
  kill -0 "$app"
  sleep .02
done
test -n "${xid:-}"
python3 "$script/x11-present.py" "$xid" --handshake "$run" --seconds 28 >"$run/sidecar.log" 2>&1
wait "$app"
trap - EXIT
python3 - "$run" <<'PY'
import json, pathlib, sys
run = pathlib.Path(sys.argv[1])
trace = json.loads((run / 'trace.json').read_text())
swaps = [e['args']['serial'] for e in trace['traceEvents']
         if e.get('name') == 'SDL swap API (not scanout)']
assert trace['metadata']['overflow_spans'] == 0 and swaps
assert (run / 'replay-start').exists() and (run / 'observed').exists()
print(f'Observer bracket covers replay and drained render reports: {len(swaps)} '
      f'swap API returns, frame serials {min(swaps)}–{max(swaps)}; not scanout')
PY
cat "$run/sidecar.log"
printf 'Logs: %s\n' "$run"
