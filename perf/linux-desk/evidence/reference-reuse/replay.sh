#!/bin/sh
set -eu
bin=${1:?pass an absolute path to the release linux_capture binary}
out=${2:?pass a fresh output directory}
mkdir -p "$out"
export SDL_VIDEODRIVER=x11 EV_LINUX_SDL=1 EV_LINUX_DIRECT_EGL=1 EV_LINUX_X11_FD_WAKE=1
export EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_PREPARE_WORKERS=2 EV_LINUX_SDL_NO_START_CAPTURE=1
export EV_LINUX_SDL_TRACE_THREAD_CPU=1 EV_LINUX_X11_REPORT_BINDING=1
export EV_LINUX_SDL_LIVE_MS=4500 EV_LINUX_GRAPHICS_PAUSE_US=0
export EV_LINUX_SDL_REPLAY_COUNT=240 EV_LINUX_SDL_REPLAY_US=8333
unset SDL_VIDEO_X11_FORCE_EGL EV_LINUX_X11_SWAP_FIRST EV_LINUX_SDL_TRACE_GPU
i=0
for reuse in 0 1 1 0 1 0 0 1; do
    i=$((i+1))
    base="$out/${i}-${reuse}"
    EV_LINUX_X11_REUSE_REFS="$reuse" EV_LINUX_SDL_TRACE="$base.json" "$bin" "$out/unused.png" feed dark 1120 >"$base.log" 2>&1
done
touch "$out/done"
