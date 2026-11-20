#!/bin/sh
# Run from the root of the Linux Desk lab on a graphical X11 display.
# This is a queue/foreground/GL diagnostic, not a hardware FPS test.
set -eu
renderer=${1:-target/release/linux_capture}
out=${2:-/tmp/desk-linux-native-replay}
test -x "$renderer"
: "${DISPLAY:?run within a graphical X11 desktop}"
mkdir -p "$out"
export SDL_VIDEODRIVER=x11 EV_LINUX_DIRECT_EGL=1 EV_LINUX_SDL=1
export EV_LINUX_SDL_REPLAY_COUNT=240 EV_LINUX_SDL_REPLAY_US=8333
export EV_LINUX_SDL_LIVE_MS=3600 EV_LINUX_PREPARE_WORKERS=2
export EV_LINUX_CAPTURE_HEIGHT=800
run() {
  file="$out/$1-$2"
  case "$1" in
    direct)
      (unset EV_LINUX_GRAPHICS_WORKER EV_LINUX_GRAPHICS_PAUSE_US
       "$renderer" "$file.png" feed dark 1200) >"$file.log" 2>&1 ;;
    worker)
      EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_GRAPHICS_PAUSE_US=0 \
        "$renderer" "$file.png" feed dark 1200 >"$file.log" 2>&1 ;;
    held)
      EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_GRAPHICS_PAUSE_US=30000 \
        "$renderer" "$file.png" feed dark 1200 >"$file.log" 2>&1 ;;
  esac
}
for repeat in 1 2 3; do
  if [ "$repeat" = 2 ]; then
    run worker "$repeat"; run direct "$repeat"
  else
    run direct "$repeat"; run worker "$repeat"
  fi
done
run held 1
