#!/bin/sh
set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
mount -t proc proc /proc
mount -t sysfs sysfs /sys
if ! grep -qs ' /dev devtmpfs ' /proc/mounts; then
  mount -t devtmpfs devtmpfs /dev
fi
mount -t tmpfs -o mode=700 tmpfs /run
# Firecracker's CtrlAltDel must signal PID 1, not reboot behind its back.
printf '0\n' >/proc/sys/kernel/ctrl-alt-del
exec >/dev/console 2>&1
ip link set lo up
export HOME=/data/root EV_STATE=/data/state EV_HOME=/data/home CODEX_HOME=/run/codex USER=root LANG=C
mkdir -p "$HOME" "$EV_STATE" "$EV_HOME" "$CODEX_HOME" /work
chmod 700 "$HOME" "$EV_STATE" "$EV_HOME" "$CODEX_HOME"
if ! test -e "$EV_HOME/settings.json"; then
  printf '%s\n' '{"tailscale":false}' >"$EV_HOME/settings.json"
  chmod 600 "$EV_HOME/settings.json"
fi
cd /work
/bin/bash -c 'echo EV_GUEST_BASH_READY'
/bin/ev serve --tailscale=false &
server=$!
/bin/ev vm guest-bridge &
bridge=$!
shutdown() {
  trap '' INT TERM
  if timeout 30 /bin/ev stop; then
    remaining=100
    while kill -0 "$server" 2>/dev/null && test "$remaining" -gt 0; do
      remaining=$((remaining - 1))
      sleep 0.1
    done
    if test "$remaining" -eq 0; then
      echo EV_GUEST_SHUTDOWN_FAILED_SERVER_TIMEOUT
      while true; do sleep 3600; done
    fi
    wait "$server" || true
    kill "$bridge" 2>/dev/null || true
    wait "$bridge" 2>/dev/null || true
    sync
    if mount -o remount,ro /; then
      echo EV_GUEST_SHUTDOWN_SYNCED
      # this pinned microVM kernel has no poweroff device; reboot exits Firecracker.
      reboot -f
    fi
  fi
  echo EV_GUEST_SHUTDOWN_FAILED
  # retain the guest rather than silently force a failed graceful shutdown.
  while true; do sleep 3600; done
}
trap shutdown INT TERM
# wait can be interrupted by the shutdown signal sent to PID 1.
wait "$server" || true
echo EV_GUEST_SERVER_EXITED
kill "$bridge" 2>/dev/null || true
wait "$bridge" 2>/dev/null || true
sync
reboot -f
