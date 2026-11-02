#!/bin/sh
# private fixtures exercise generated launchers without Launch Services or a GUI.
set -eu
root=$(CDPATH= cd -- "${0%/*}/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/ev-app-test.XXXXXX")
work=$(CDPATH= cd -- "$work" && pwd)
trap 'rm -rf "$work"' EXIT HUP INT TERM
mkdir -p "$work/source/packaging/macos" "$work/commands" "$work/bin with 'quote" "$work/apps with 'quote"
cp "$root/Makefile" "$work/source/Makefile"
mkdir -p "$work/source/scripts"
cp "$root/scripts/install.sh" "$work/source/scripts/"
fixture=$work/source/packaging/macos
cp "$root/packaging/macos/Info.plist" "$root/packaging/macos/ev.icns" "$fixture/"
sed "s|/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister|lsregister|; s|/usr/bin/open|$work/commands/open|" "$root/packaging/macos/install.sh" >"$fixture/install.sh"
chmod +x "$fixture/install.sh"
cat >"$work/commands/cargo" <<'EOF'
#!/bin/sh
set -eu
case " $* " in
    *' -p ev-view '*) output=ev-view ;;
    *' -p ev-cli '*) output=ev ;;
    *) exit 91 ;;
esac
mkdir -p "$CARGO_TARGET_DIR/release"
cp "$TEST_ROOT/viewer" "$CARGO_TARGET_DIR/release/$output"
EOF
real_mktemp=$(command -v mktemp)
export TEST_REAL_MKTEMP=$real_mktemp
cat >"$work/commands/mktemp" <<'EOF'
#!/bin/sh
if [ "${FAIL_WRAPPER_TEMP-}" = 1 ]; then
    case "$*" in *.ev-view-install.*) exit 98 ;; esac
fi
exec "$TEST_REAL_MKTEMP" "$@"
EOF
cat >"$work/commands/uname" <<'EOF'
#!/bin/sh
printf 'Darwin\n'
EOF
cat >"$work/commands/codesign" <<'EOF'
#!/bin/sh
[ "${FAIL_SIGN-}" != 1 ]
EOF
cat >"$work/commands/lsregister" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$TEST_ROOT/registration"
EOF
cat >"$work/commands/open" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$TEST_ROOT/open-args"
EOF
cat >"$work/viewer" <<'EOF'
#!/bin/sh
printf '%s\n' "$@"
exit 37
EOF
cat >"$work/bin with 'quote/ev" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$TEST_ROOT/cli-args"
printf '%s\n' "$PATH" > "$TEST_ROOT/path"
EOF
chmod +x "$work/commands/"* "$work/bin with 'quote/ev" "$work/viewer"
export TEST_ROOT=$work PATH="$work/commands:$PATH" BINDIR="$work/bin with 'quote" APPDIR="$work/apps with 'quote" VIEW_BIN="$work/viewer"
export CARGO_TARGET_DIR="$work/build cache"
(cd "$work/source" && make -s install)
[ -x "$APPDIR/ev.app/Contents/MacOS/ev-view" ]
grep -Fx "$APPDIR/ev.app" "$work/registration"
cat >"$BINDIR/ev" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$TEST_ROOT/cli-args"
printf '%s\n' "$PATH" > "$TEST_ROOT/path"
EOF
chmod +x "$BINDIR/ev"
echo 'PASS default Darwin make install publishes signed artifacts and registers exact quoted path'
HOME="$work/home" EV_STATE=relative-state EV_HOME=relative-home CODEX_HOME=relative-codex "$BINDIR/ev-view" open 'a b'
grep -Fx "EV_STATE=$PWD/relative-state" "$work/open-args"
grep -Fx "$APPDIR/ev.app" "$work/open-args"
grep -Fx 'a b' "$work/open-args"
echo 'PASS GUI wrapper forwards arguments and absolute environment through exact app'
for command in sessions dump perf; do
    status=0
    "$BINDIR/ev-view" "$command" 'a b' >"$work/raw-args" || status=$?
    [ "$status" = 37 ]
    printf '%s\na b\n' "$command" >"$work/expected"
    cmp "$work/expected" "$work/raw-args"
    echo "PASS $command keeps foreground output and status"
done
status=0
EV_VIEW_EXEC=1 "$BINDIR/ev-view" open 'a b' >"$work/raw-args" || status=$?
[ "$status" = 37 ]
echo 'PASS --exec marker bypasses Launch Services recursion'
PATH=/usr/bin:/bin "$APPDIR/ev.app/Contents/MacOS/ev-launch" 'a b'
printf 'view\n--exec\na b\n' >"$work/expected"
cmp "$work/expected" "$work/cli-args"
grep -F '/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin:' "$work/path"
echo 'PASS bundle uses standalone CLI and appends conventional tool paths'
printf previous >"$APPDIR/ev.app/Contents/Resources/previous"
cp "$BINDIR/ev-view" "$work/previous-wrapper"
if FAIL_WRAPPER_TEMP=1 sh "$fixture/install.sh"; then
    echo 'FAIL wrapper staging failure accepted' >&2
    exit 1
fi
set -- "$APPDIR"/.ev-install.*
[ ! -e "$1" ]
[ "$(cat "$APPDIR/ev.app/Contents/Resources/previous")" = previous ]
cmp "$BINDIR/ev-view" "$work/previous-wrapper"
echo 'PASS wrapper staging failure removes temporary app staging and preserves installation'
if FAIL_SIGN=1 sh "$fixture/install.sh"; then
    echo 'FAIL signing failure accepted' >&2
    exit 1
fi
[ "$(cat "$APPDIR/ev.app/Contents/Resources/previous")" = previous ]
cmp "$BINDIR/ev-view" "$work/previous-wrapper"
echo 'PASS signing failure preserves previous app and wrapper'
(cd "$work/source" && make -s install INSTALL_VIEW= BINDIR="$work/cli-only" APPDIR="$work/no-app")
[ -x "$work/cli-only/ev" ] && [ ! -e "$work/no-app" ] && [ ! -e "$work/cli-only/ev-view" ]
echo 'PASS CLI-only opt-out has no app effects'
printf '#!/bin/sh\nprintf "Linux\\n"\n' >"$work/commands/uname"
(cd "$work/source" && make -s install BINDIR="$work/linux" APPDIR="$work/no-linux-app")
[ -x "$work/linux/ev" ] && [ ! -e "$work/no-linux-app" ] && [ ! -e "$work/linux/ev-view" ]
echo 'PASS default Linux install remains CLI-only'

# environment values are data, not recipe shell source.
printf '#!/bin/sh\nprintf "Darwin\\n"\n' >"$work/commands/uname"
APPDIR="$work/"'apps $literal "quoted"' export APPDIR
(cd "$work/source" && make -s local-app-install)
[ -x "$APPDIR/ev.app/Contents/MacOS/ev-view" ]
echo 'PASS Make passes literal dollars and double quotes in APPDIR unchanged'
