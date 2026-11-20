#!/bin/sh
set -eu
bin=${1:?pass an absolute path to the release linux_capture binary}
out=${2:?pass a fresh output directory}
mkdir -p "$out"
export SDL_VIDEODRIVER=x11 EV_LINUX_SDL=1 EV_LINUX_DIRECT_EGL=1 EV_LINUX_X11_FD_WAKE=1
export EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_PREPARE_WORKERS=2 EV_LINUX_SDL_NO_START_CAPTURE=1
export EV_LINUX_SDL_TRACE_THREAD_CPU=1 EV_LINUX_X11_REPORT_BINDING=1
export EV_LINUX_SDL_LIVE_MS=3850 EV_LINUX_SDL_SELECTION_REPLAY=1
unset EV_LINUX_SDL_REPLAY_COUNT SDL_VIDEO_X11_FORCE_EGL EV_LINUX_X11_SWAP_FIRST EV_LINUX_SDL_TRACE_GPU
unset EV_LINUX_X11_FENCE_HITS EV_LINUX_X11_OBSERVER_DIR EV_LINUX_EGL_PIPELINE
i=0
failed=0
for delay in 0 30000 30000 0; do
    i=$((i+1))
    base="$out/$i-$delay"
    status=0
    EV_LINUX_GRAPHICS_PAUSE_US="$delay" EV_LINUX_SDL_TRACE="$base.json" \
        "$bin" "$out/unused.png" feed dark 1120 >"$base.log" 2>&1 || status=$?
    [ "$status" = 0 ] || failed=1
    printf '%s\n' "$status" > "$base.exit"
done
exit "$failed"
