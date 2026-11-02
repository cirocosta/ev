#!/bin/sh
# exercise the real install recipes with isolated build and Docker fixtures.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/ev-install-test.XXXXXX")
viewer_pid=
cleanup() {
    if [ -n "$viewer_pid" ]; then
        kill "$viewer_pid" 2>/dev/null || true
        wait "$viewer_pid" 2>/dev/null || true
    fi
    exec 3>&-
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
fixture="$work/source checkout"
mkdir -p "$fixture/scripts" "$work/commands"
cp "$root/Makefile" "$fixture/Makefile"
cp "$root/scripts/install.sh" "$fixture/scripts/install.sh"
cat >"$work/commands/cargo" <<'EOF'
#!/bin/sh
set -eu
printf '%s | bundle=%s | debug=%s incremental=%s\n' "$*" "${EV_WORKER_BUNDLE_ID-}" "${CARGO_PROFILE_RELEASE_DEBUG-}" "${CARGO_INCREMENTAL-}" >> "$INSTALL_TEST_ROOT/cargo.log"
case "$1" in
    run) printf '%s\n' fixture-bundle ;;
    build)
        profile=release
        if [ "${2-}" = --profile ]; then profile=$3; fi
        case "$profile" in dev|test) profile=debug ;; esac
        case " $* " in
            *' -p ev-view '*) output="$CARGO_TARGET_DIR/$profile/ev-view" ;;
            *' -p ev-validate '*) output="$CARGO_TARGET_DIR/$profile/ev-validate" ;;
            *' -p ev-cli '*) output="$CARGO_TARGET_DIR/$profile/ev" ;;
            *) echo 'unexpected fixture Cargo package' >&2; exit 91 ;;
        esac
        mkdir -p "$(dirname -- "$output")"
        printf '#!/bin/sh\nexit 0\n' > "$output" ;;
    *) echo 'unexpected fixture Cargo command' >&2; exit 92 ;;
esac
EOF
cat >"$work/commands/docker" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$INSTALL_TEST_ROOT/docker.log"
[ "${INSTALL_TEST_DOCKER_READY-}" = 1 ]
EOF
cat >"$work/commands/install" <<'EOF'
#!/bin/sh
set -eu
if [ "${INSTALL_TEST_FAIL_VIEW_COPY-}" = 1 ] && [ "$#" = 4 ]; then
    case "$3" in
        */release/ev-view) printf partial > "$4"; exit 97 ;;
    esac
fi
exec "$INSTALL_TEST_REAL_INSTALL" "$@"
EOF
cat >"$fixture/scripts/build-workers.sh" <<'EOF'
#!/bin/sh
set -eu
printf '%s\n' called >> "$INSTALL_TEST_ROOT/producer.log"
for platform in linux-amd64 linux-arm64 darwin-amd64 darwin-arm64; do
    mkdir -p "$INSTALL_TEST_ROOT/produced/$platform"
    printf '%s\n' "$platform" > "$INSTALL_TEST_ROOT/produced/$platform/ev"
done
printf '%s\n' "$INSTALL_TEST_ROOT/produced"
EOF
chmod +x "$work/commands/cargo" "$work/commands/docker" "$work/commands/install" "$fixture/scripts/build-workers.sh"
export INSTALL_TEST_ROOT="$work"
INSTALL_TEST_REAL_INSTALL=$(command -v install)
export INSTALL_TEST_REAL_INSTALL
export PATH="$work/commands:$PATH"
export BINDIR="$work/installed binaries"
export CARGO_TARGET_DIR="$work/build target"
unset INSTALL_WORKERS WORKER_ARTIFACTS INSTALL_VIEW INSTALL_VALIDATE INSTALL_TEST_DOCKER_READY INSTALL_TEST_FAIL_VIEW_COPY
# the viewer installs by default on macOS only; these cases ask for it.
export INSTALL_VIEW=view-install
run_make() { (cd "$fixture" && make -s "$@") >"$work/stdout" 2>"$work/stderr"; }
fail() {
    echo "FAIL $*" >&2
    cat "$work/stdout" "$work/stderr" >&2
    exit 1
}
reset() { rm -rf "$BINDIR" "$CARGO_TARGET_DIR" "$work/cargo.log" "$work/docker.log" "$work/producer.log"; }
native_pair() {
    [ -x "$BINDIR/ev" ] && [ -x "$BINDIR/ev-view" ] || fail 'native executables missing'
    set -- "$BINDIR"/*
    [ "$#" = 2 ] || fail 'default install added another artifact'
    "$BINDIR/ev" && "$BINDIR/ev-view" || fail 'native executables do not run'
}

run_make dev-install || fail 'development make install'
native_pair
for package in ev-cli ev-view; do
    grep -F "build --profile release -p $package | bundle= | debug=1 incremental=0" "$work/cargo.log" >/dev/null || fail "development flags missing for $package"
done
[ ! -e "$work/docker.log" ] || fail 'development install accessed Docker'
echo 'PASS dev-install uses release debug info, no incremental cache, and the supplied install/cache paths'

reset
run_make dev-install INSTALL_VIEW= || fail 'headless development install'
[ -x "$BINDIR/ev" ] && [ ! -e "$BINDIR/ev-view" ] || fail 'development headless artifact set'
echo 'PASS dev-install preserves the headless opt-out'

reset
run_make install || fail 'plain make install'
native_pair
[ ! -e "$work/docker.log" ] && [ ! -e "$work/producer.log" ] || fail 'native install accessed Docker or worker producer'
echo 'PASS plain make install installs only ev and ev-view without Docker'

reset
mkdir -p "$BINDIR"
# use a native fixture without relocating a platform-signed system binary.
cat >"$work/viewer.c" <<'EOF'
#include <unistd.h>
int main(void) {
    char byte;
    return read(STDIN_FILENO, &byte, 1) < 0;
}
EOF
"${CC:-cc}" "$work/viewer.c" -o "$BINDIR/ev-view"
mkfifo "$work/viewer-input"
"$BINDIR/ev-view" <"$work/viewer-input" &
viewer_pid=$!
exec 3>"$work/viewer-input"
sleep 0.05
kill -0 "$viewer_pid" || fail 'running executable fixture exited early'
previous=$(ls -di "$BINDIR/ev-view")
previous=${previous%% *}
run_make install || fail 'install over running viewer executable'
current=$(ls -di "$BINDIR/ev-view")
current=${current%% *}
[ "$current" != "$previous" ] || fail 'viewer publication overwrote the running inode'
kill -0 "$viewer_pid" || fail 'installation stopped the running viewer'
native_pair
kill "$viewer_pid"
wait "$viewer_pid" 2>/dev/null || true
viewer_pid=
exec 3>&-
echo 'PASS viewer replacement is atomic while its previous executable is running'

reset
mkdir -p "$BINDIR"
printf '%s\n' old-cli >"$BINDIR/ev"
printf '%s\n' old-viewer >"$BINDIR/ev-view"
export INSTALL_TEST_FAIL_VIEW_COPY=1
if run_make install; then fail 'injected viewer copy failure succeeded'; fi
unset INSTALL_TEST_FAIL_VIEW_COPY
[ "$(cat "$BINDIR/ev-view")" = old-viewer ] && [ "$(cat "$BINDIR/ev")" = old-cli ] || fail 'failed viewer copy changed installed executables'
set -- "$BINDIR"/.ev-view-install.*
[ ! -e "$1" ] || fail 'failed viewer copy left a temporary executable'
echo 'PASS failed viewer staging preserves installed executables and removes the temporary file'

reset
run_make install INSTALL_VIEW= || fail 'headless make install'
[ -x "$BINDIR/ev" ] && [ ! -e "$BINDIR/ev-view" ] && [ ! -e "$BINDIR/ev-validate" ] || fail 'headless artifact set'

reset
(run_make install INSTALL_VIEW=) || fail 'default make install'
[ ! -e "$BINDIR/ev-view" ] || fail 'explicit CLI-only install added viewer'
echo 'PASS explicit CLI-only install omits viewer'
[ ! -e "$work/docker.log" ] || fail 'headless install accessed Docker'
echo 'PASS headless opt-out installs only ev'

reset
(cd "$fixture" && scripts/install.sh) >"$work/stdout" 2>"$work/stderr" || fail 'direct native installer'
[ -x "$BINDIR/ev" ] && [ ! -e "$work/docker.log" ] || fail 'direct installer default requires Docker'
echo 'PASS direct installer defaults to the native executable'

reset
artifacts="$work/prebuilt workers"
for platform in linux-amd64 linux-arm64 darwin-amd64 darwin-arm64; do
    mkdir -p "$artifacts/$platform"
    printf '%s\n' "$platform" >"$artifacts/$platform/ev"
done
run_make install "WORKER_ARTIFACTS=$artifacts" || fail 'prebuilt worker convenience'
native_pair
[ ! -e "$work/docker.log" ] && [ ! -e "$work/producer.log" ] || fail 'prebuilt install invoked Docker or producer'
grep -F 'bundle=fixture-bundle' "$work/cargo.log" >/dev/null || fail 'local CLI did not bind prebuilt bundle'
for platform in linux-amd64 linux-arm64 darwin-amd64 darwin-arm64; do
    grep -F "$platform=$artifacts/$platform/ev" "$work/cargo.log" >/dev/null || fail 'prebuilt target missing'
done
[ -d "$artifacts" ] || fail 'installer removed supplied artifacts'
echo 'PASS prebuilt workers enable the bundle without a second flag or Docker'

reset
mkdir -p "$BINDIR"
printf '%s\n' old-cli >"$BINDIR/ev"
printf '%s\n' old-viewer >"$BINDIR/ev-view"
if run_make install INSTALL_WORKERS=1; then fail 'explicit worker build accepted unavailable Docker'; fi
[ "$(cat "$BINDIR/ev")" = old-cli ] && [ "$(cat "$BINDIR/ev-view")" = old-viewer ] || fail 'preflight replaced installed executables'
[ ! -e "$work/cargo.log" ] || fail 'preflight built before checking Docker'
echo 'PASS explicit Docker requirement fails before a partial install'

reset
if run_make install INSTALL_WORKERS=0 "WORKER_ARTIFACTS=$artifacts"; then fail 'explicit disabled bundles accepted artifacts'; fi
[ ! -e "$BINDIR" ] && [ ! -e "$work/cargo.log" ] || fail 'conflicting options caused installation effects'
echo 'PASS explicit disabled bundles reject conflicting artifacts before installation'

reset
export INSTALL_TEST_DOCKER_READY=1
run_make install INSTALL_WORKERS=1 || fail 'explicit portable worker production'
native_pair
[ -s "$work/docker.log" ] && [ -s "$work/producer.log" ] || fail 'explicit portable worker build not invoked'
grep -F 'bundle=fixture-bundle' "$work/cargo.log" >/dev/null || fail 'local CLI did not bind produced bundle'
[ ! -e "$work/produced" ] || fail 'installer retained its temporary producer artifacts'
echo 'PASS explicit worker production remains available and cleans owned artifacts'

for profile in dev test dist; do
    reset
    run_make install INSTALL_VIEW= "CLI_PROFILE=$profile" || fail "CLI profile $profile"
    [ -x "$BINDIR/ev" ] || fail "CLI profile $profile did not install an executable"
    echo "PASS CLI profile $profile installs from Cargo's output directory"
done
