set -eu
s=$1
b=$(command -v ev || true)
if [ -z "$s" ]; then
 s=${EV_STATE:-"$HOME/.local/state/ev"}/ev.sock
 if [ ! -e "$s" ] && [ ! -L "$s" ]; then
  for candidate in "$HOME"/.local/share/ev/ssh/bin/*/ev; do
   if [ -f "$candidate" ] && [ -x "$candidate" ]; then
    b=$candidate; s="$HOME/.local/share/ev/ssh/state/ev.sock"; break
   fi
  done
 fi
fi
kind=absent
if [ -L "$s" ]; then kind=symlink
elif [ -S "$s" ]; then kind=socket
elif [ -e "$s" ]; then kind=other
fi
printf 'EVSSH2\n%s\n%s\n%s\n%s\n%s\n' "$s" "$b" "$(uname -s)" "$(uname -m)" "$kind"
