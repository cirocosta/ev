set -eu
umask 077
digest=$1; token=$2
case "$digest" in *[!0-9a-f]*|'') exit 1;; esac
case "$token" in *[!0-9a-f]*|'') exit 1;; esac
[ "${#digest}" = 64 ] && [ "${#token}" = 64 ] || exit 1
root="$HOME/.local/share/ev/ssh/bin/$digest"
mkdir -p "$root"
tmp="$root/upload.$token"
# noclobber prevents following or replacing a preexisting upload.
(set -C; : > "$tmp") || exit 1
trap 'rm -f "$tmp"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
cat > "$tmp"
if command -v sha256sum >/dev/null 2>&1; then actual=$(sha256sum "$tmp"); else actual=$(shasum -a 256 "$tmp"); fi
actual=${actual%% *}
[ "$actual" = "$digest" ] || { echo 'Artifact digest mismatch' >&2; exit 1; }
chmod 700 "$tmp"
# linking never overwrites an existing content-addressed executable.
ln "$tmp" "$root/ev" 2>/dev/null || { echo 'Artifact already exists; inspect it before retrying' >&2; exit 1; }
printf 'EVINSTALL1\n%s\n%s\n' "$root/ev" "$HOME/.local/share/ev/ssh/state/ev.sock"
