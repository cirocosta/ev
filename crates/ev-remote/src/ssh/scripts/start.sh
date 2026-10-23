set -eu
b=$1; s=$2; action=$3
[ ! -e "$s" ] && [ ! -L "$s" ] || { echo 'A socket or file already exists; inspect the remote server before starting.' >&2; exit 1; }
state=$(dirname "$s")
if [ "$action" = install ]; then
 case "$state" in "$HOME/.local/share/ev/ssh/state") ;; *) echo 'Unsafe installation state' >&2; exit 1;; esac
fi
umask 077
mkdir -p "$state"
[ "$s" = "$state/ev.sock" ] || { echo 'Starting requires a socket named ev.sock in its state directory.' >&2; exit 1; }
EV_STATE="$state" nohup "$b" serve --tailscale=false </dev/null >"$state/ssh-start.log" 2>&1 &
