set -eu
digest=$1; token=$2
case "$digest" in *[!0-9a-f]*|'') exit 1;; esac
case "$token" in *[!0-9a-f]*|'') exit 1;; esac
[ "${#digest}" = 64 ] && [ "${#token}" = 64 ] || exit 1
rm -f "$HOME/.local/share/ev/ssh/bin/$digest/upload.$token"
