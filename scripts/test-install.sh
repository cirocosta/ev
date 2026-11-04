#!/bin/sh
# exercise the real install recipes with isolated build and Docker fixtures.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/ev-install-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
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
chmod +x "$work/commands/cargo" "$work/commands/docker" "$fixture/scripts/build-workers.sh"
export INSTALL_TEST_ROOT="$work"
export PATH="$work/commands:$PATH"
export BINDIR="$work/installed binaries"
export CARGO_TARGET_DIR="$work/build target"
unset INSTALL_WORKERS WORKER_ARTIFACTS INSTALL_VALIDATE INSTALL_TEST_DOCKER_READY
# test-local-app-install.sh covers the app that macOS adds by default.
export INSTALL_VIEW=
run_make() { (cd "$fixture" && make -s "$@") >"$work/stdout" 2>"$work/stderr"; }
fail() {
    echo "FAIL $*" >&2
    cat "$work/stdout" "$work/stderr" >&2
    exit 1
}
reset() { rm -rf "$BINDIR" "$CARGO_TARGET_DIR" "$work/cargo.log" "$work/docker.log" "$work/producer.log"; }
native_only() {
    [ -x "$BINDIR/ev" ] || fail 'native executable missing'
    set -- "$BINDIR"/*
    [ "$#" = 1 ] || fail 'default install added another artifact'
    "$BINDIR/ev" || fail 'native executable does not run'
}

run_make dev-install || fail 'development make install'
native_only
grep -F "build --profile release -p ev-cli | bundle= | debug=1 incremental=0" "$work/cargo.log" >/dev/null || fail 'development flags missing'
[ ! -e "$work/docker.log" ] || fail 'development install accessed Docker'
echo 'PASS dev-install uses release debug info, no incremental cache, and the supplied install/cache paths'

reset
run_make install || fail 'plain make install'
native_only
[ ! -e "$work/docker.log" ] && [ ! -e "$work/producer.log" ] || fail 'native install accessed Docker or worker producer'
echo 'PASS plain make install installs only ev without Docker'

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
native_only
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
if run_make install INSTALL_WORKERS=1; then fail 'explicit worker build accepted unavailable Docker'; fi
[ "$(cat "$BINDIR/ev")" = old-cli ] || fail 'preflight replaced the installed executable'
[ ! -e "$work/cargo.log" ] || fail 'preflight built before checking Docker'
echo 'PASS explicit Docker requirement fails before a partial install'

reset
if run_make install INSTALL_WORKERS=0 "WORKER_ARTIFACTS=$artifacts"; then fail 'explicit disabled bundles accepted artifacts'; fi
[ ! -e "$BINDIR" ] && [ ! -e "$work/cargo.log" ] || fail 'conflicting options caused installation effects'
echo 'PASS explicit disabled bundles reject conflicting artifacts before installation'

reset
export INSTALL_TEST_DOCKER_READY=1
run_make install INSTALL_WORKERS=1 || fail 'explicit portable worker production'
native_only
[ -s "$work/docker.log" ] && [ -s "$work/producer.log" ] || fail 'explicit portable worker build not invoked'
grep -F 'bundle=fixture-bundle' "$work/cargo.log" >/dev/null || fail 'local CLI did not bind produced bundle'
[ ! -e "$work/produced" ] || fail 'installer retained its temporary producer artifacts'
echo 'PASS explicit worker production remains available and cleans owned artifacts'

for profile in dev test dist; do
    reset
    run_make install "CLI_PROFILE=$profile" || fail "CLI profile $profile"
    [ -x "$BINDIR/ev" ] || fail "CLI profile $profile did not install an executable"
    echo "PASS CLI profile $profile installs from Cargo's output directory"
done
