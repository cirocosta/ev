#!/bin/sh
# exercise the real install recipes with isolated build and Docker fixtures.
set -eu

PLATFORMS='linux-amd64 linux-arm64 darwin-amd64 darwin-arm64'

write_fixtures() {
    mkdir -p "$fixture/scripts" "$fixture/packaging/macos" "$work/commands"
    cp "$root/packaging/macos/bundle.sh" "$fixture/packaging/macos/"
    cp "$root/Makefile" "$fixture/Makefile"
    cp "$root/scripts/install.sh" "$fixture/scripts/install.sh"
    cat >"$work/commands/cargo" <<'EOF'
#!/bin/sh
set -eu
printf '%s | bundle=%s | debug=%s incremental=%s release_incremental=%s dist_incremental=%s\n' "$*" "${EV_WORKER_BUNDLE_ID-}" "${CARGO_PROFILE_RELEASE_DEBUG-}" "${CARGO_INCREMENTAL-}" "${CARGO_PROFILE_RELEASE_INCREMENTAL-}" "${CARGO_PROFILE_DIST_INCREMENTAL-}" >> "$INSTALL_TEST_ROOT/cargo.log"
case "$1" in
    run) printf '%s\n' fixture-bundle ;;
    build)
        profile=release
        if [ "${2-}" = --profile ]; then profile=$3; fi
        case "$profile" in dev|test) profile=debug ;; esac
        case " $* " in
            *' -p ev-cli '*) output="$CARGO_TARGET_DIR/$profile/ev" ;;
            *' -p ev-desk '*) output="$CARGO_TARGET_DIR/$profile/ev-view" ;;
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
}

fail() {
    echo "FAIL $*" >&2
    cat "$work/stdout" "$work/stderr" >&2
    exit 1
}

run_make() {
    (cd "$fixture" && make -s "$@") >"$work/stdout" 2>"$work/stderr"
}

reset() {
    rm -rf "$BINDIR" "$CARGO_TARGET_DIR" "$work/cargo.log" "$work/docker.log" "$work/producer.log"
}

native_only() {
    [ -x "$BINDIR/ev" ] || fail 'native executable missing'
    set -- "$BINDIR"/*
    [ "$#" = 1 ] || fail 'default install added another artifact'
    "$BINDIR/ev" || fail 'native executable does not run'
}

test_dev_install() {
    run_make dev-install || fail 'development make install'
    native_only
    grep -F "build --profile release -p ev-cli | bundle= | debug=1 incremental=0" "$work/cargo.log" >/dev/null || fail 'development flags missing'
    [ ! -e "$work/docker.log" ] || fail 'development install accessed Docker'
    echo 'PASS dev-install uses release debug info, no incremental cache, and the supplied install/cache paths'
}

test_plain_install() {
    run_make install || fail 'plain make install'
    native_only
    [ ! -e "$work/docker.log" ] && [ ! -e "$work/producer.log" ] || fail 'native install accessed Docker or worker producer'
    grep -Fx 'build --profile release -p ev-cli | bundle= | debug= incremental= release_incremental= dist_incremental=' "$work/cargo.log" >/dev/null || fail 'plain CLI profile or environment'
    echo 'PASS plain make install installs only ev without Docker'
}

test_direct_installer() {
    (cd "$fixture" && scripts/install.sh) >"$work/stdout" 2>"$work/stderr" || fail 'direct native installer'
    [ -x "$BINDIR/ev" ] && [ ! -e "$work/docker.log" ] || fail 'direct installer default requires Docker'
    echo 'PASS direct installer defaults to the native executable'
}

test_upgrade_preserves_git_and_scratch() {
    local custom="$work/upgrade ignore" old="$fixture/.agi.local/recording.mov"
    git config --global core.excludesFile "$custom"
    printf '%s' 'keep-this/' >"$custom"
    cp "$custom" "$work/before ignore"
    cp "$GIT_CONFIG_GLOBAL" "$work/before config"
    mkdir -p "$fixture/.agi.local"
    printf '%s' 'private fixture' >"$old"
    cp "$root/.gitignore" "$fixture/.gitignore"
    git -C "$fixture" init --quiet --template=
    run_make install || fail 'ordinary upgrade'
    cmp -s "$work/before config" "$GIT_CONFIG_GLOBAL" || fail 'upgrade changed Git config'
    cmp -s "$work/before ignore" "$custom" || fail 'upgrade changed global ignores'
    [ "$(cat "$old")" = 'private fixture' ] && [ ! -e "$fixture/.ev.local" ] || fail 'upgrade changed old scratch files'
    git -C "$fixture" check-ignore -q .agi.local/recording.mov || fail 'old scratch visible to Git'
    git -C "$fixture" check-ignore -q .ev.local/recording.mov || fail 'new scratch visible to Git'
    git config --global --unset core.excludesFile
    echo 'PASS default upgrade preserves Git settings and keeps existing scratch files private'
}

test_xdg_git_config() (
    unset GIT_CONFIG_GLOBAL
    mkdir -p "$XDG_CONFIG_HOME/git"
    git config --file "$XDG_CONFIG_HOME/git/config" core.excludesFile '~/custom ignore'
    git config --file "$HOME/.gitconfig" user.name example
    git -C "$fixture" config core.excludesFile "$work/checkout ignore"
    run_make install INSTALL_GIT_IGNORE=1 || fail 'install with both global Git config files'
    grep -Fxq '.ev.local/' "$HOME/custom ignore" || fail 'ignored XDG setting with ~/.gitconfig present'
    [ ! -e "$work/checkout ignore" ] || fail 'used checkout-local excludes'
    echo 'PASS opt-in reads both global config files and skips checkout settings'
)

test_global_git_ignore() {
    local repo="$work/ignore probe" expected="$work/expected ignore" custom="$work/dot files/custom ignore"
    mkdir -p "$repo" "$XDG_CONFIG_HOME/git" "$(dirname -- "$custom")"
    git -C "$repo" init --quiet
    mkdir -p "$repo/nested/.ev.local" "$repo/cache-output"
    printf '%s' 'cache-output/' >"$XDG_CONFIG_HOME/git/ignore"
    printf '%s\n' 'cache-output/' '.ev.local/' >"$expected"
    run_make install INSTALL_GIT_IGNORE=1 || fail 'install with Git default excludes'
    cmp -s "$expected" "$XDG_CONFIG_HOME/git/ignore" || fail 'default ignores were not preserved and extended'
    git -C "$repo" check-ignore -q nested/.ev.local/probe || fail 'default global ignore not in effect'
    git -C "$repo" check-ignore -q cache-output/probe || fail 'existing global ignore not in effect'
    run_make install INSTALL_GIT_IGNORE=1 || fail 'reinstall with Git default excludes'
    cmp -s "$expected" "$XDG_CONFIG_HOME/git/ignore" || fail 'reinstall duplicated the ignore rule'

    git config --global core.excludesFile "$custom"
    printf '%s\r\n' '.DS_Store' >"$custom"
    run_make install INSTALL_GIT_IGNORE=1 || fail 'install with a custom excludes path'
    printf '%s\r\n%s\n' '.DS_Store' '.ev.local/' >"$expected"
    cmp -s "$expected" "$custom" || fail 'custom ignores were not preserved and extended'
    [ "$(git -C "$repo" check-ignore -v nested/.ev.local/probe | cut -f1)" = "$custom:2:.ev.local/" ] || fail 'Git does not use the custom rule'
    printf '%s\n' '.ev.local/' '!.ev.local/' >"$custom"
    cp "$custom" "$expected"
    run_make install INSTALL_GIT_IGNORE=1 || fail 'install with an explicit ignore exception'
    cmp -s "$expected" "$custom" || fail 'install changed an existing exception'
    if git -C "$repo" check-ignore -q nested/.ev.local/probe; then fail 'exception was overridden'; fi
    grep -Fq '.ev.local/ to the Git global ignore' "$work/stderr" || fail 'ineffective ignore rule went unreported'
    printf '%s\r\n' '!.ev.local/' >"$custom"
    cp "$custom" "$expected"
    run_make install INSTALL_GIT_IGNORE=1 || fail 'install with a standalone exception'
    cmp -s "$expected" "$custom" || fail 'install overrode a standalone exception'
    grep -Fq '.ev.local/ to the Git global ignore' "$work/stderr" || fail 'standalone exception went unreported'
    git config --global --unset core.excludesFile
    echo 'PASS install preserves global ignore entries and adds .ev.local/ once'
}

test_git_ignore_opt_out_and_unwritable_target() {
    local excludes="$work/not a regular file"
    mkdir -p "$excludes"
    git config --global core.excludesFile "$excludes"
    run_make install INSTALL_GIT_IGNORE=0 || fail 'install with Git ignore disabled'
    [ ! -s "$work/stderr" ] || fail 'opted-out install attempted to configure ignore'
    run_make install INSTALL_GIT_IGNORE=1 || fail 'unwritable excludes file blocked the install'
    grep -Fq '.ev.local/ to the Git global ignore' "$work/stderr" || fail 'missing Git ignore failure diagnostic'
    git config --global --unset core.excludesFile
    echo 'PASS Git ignore setup can be skipped and a bad target does not fail the install'
}

test_prebuilt_workers() {
    local artifacts="$work/prebuilt workers" platform
    for platform in $PLATFORMS; do
        mkdir -p "$artifacts/$platform"
        printf '%s\n' "$platform" >"$artifacts/$platform/ev"
    done
    run_make install "WORKER_ARTIFACTS=$artifacts" || fail 'prebuilt worker convenience'
    native_only
    [ ! -e "$work/docker.log" ] && [ ! -e "$work/producer.log" ] || fail 'prebuilt install invoked Docker or producer'
    grep -F 'bundle=fixture-bundle' "$work/cargo.log" >/dev/null || fail 'local CLI did not bind prebuilt bundle'
    for platform in $PLATFORMS; do
        grep -F "$platform=$artifacts/$platform/ev" "$work/cargo.log" >/dev/null || fail 'prebuilt target missing'
    done
    [ -d "$artifacts" ] || fail 'installer removed supplied artifacts'
    echo 'PASS prebuilt workers enable the bundle without a second flag or Docker'
}

test_docker_preflight() {
    mkdir -p "$BINDIR"
    printf '%s\n' old-cli >"$BINDIR/ev"
    if run_make install INSTALL_WORKERS=1; then fail 'explicit worker build accepted unavailable Docker'; fi
    [ "$(cat "$BINDIR/ev")" = old-cli ] || fail 'preflight replaced the installed executable'
    [ ! -e "$work/cargo.log" ] || fail 'preflight built before checking Docker'
    echo 'PASS explicit Docker requirement fails before a partial install'
}

test_worker_job_validation() {
    local jobs status
    for jobs in 0 00 1.5; do
        status=0
        WORKER_JOBS=$jobs bash "$root/scripts/build-workers.sh" >"$work/stdout" 2>"$work/stderr" || status=$?
        [ "$status" -eq 2 ] || fail "WORKER_JOBS=$jobs did not return a usage error"
        grep -Fx 'WORKER_JOBS must be a positive integer' "$work/stderr" >/dev/null || fail "WORKER_JOBS=$jobs diagnostic missing"
        [ ! -e "$work/docker.log" ] || fail "WORKER_JOBS=$jobs accessed Docker"
    done
    echo 'PASS zero and fractional worker jobs fail before contacting Docker'

    status=0
    WORKER_JOBS=007 bash "$root/scripts/build-workers.sh" >"$work/stdout" 2>"$work/stderr" || status=$?
    [ "$status" -eq 1 ] || fail 'valid worker jobs did not reach the failing Docker preflight'
    [ -f "$work/docker.log" ] && [ "$(cat "$work/docker.log")" = info ] || fail 'valid worker jobs did not call Docker info'
    echo 'PASS positive worker jobs with leading zeros reach Docker preflight'
}

test_worker_output_allocation_failure() {
    local status=0
    mkdir "$work/worker-commands"
    cat >"$work/worker-commands/mktemp" <<'EOF'
#!/bin/sh
set -eu
case "$2" in
    */source.XXXXXX)
        stage=${2%XXXXXX}fixture
        mkdir "$stage"
        printf '%s\n' "$stage" ;;
    */workers.XXXXXX) exit 73 ;;
    *) exit 74 ;;
esac
EOF
    chmod +x "$work/worker-commands/mktemp"
    PATH="$work/worker-commands:$PATH" INSTALL_TEST_DOCKER_READY=1 WORKER_JOBS=4 \
        EV_WORKER_CACHE="$work/worker-cache" WORKER_OUTPUT="$work/worker-output" \
        bash "$root/scripts/build-workers.sh" >"$work/stdout" 2>"$work/stderr" || status=$?
    [ "$status" -eq 73 ] || fail 'worker build did not preserve the output allocation error'
    [ ! -e "$work/worker-cache/source.fixture" ] || fail 'output allocation failure left worker source staging behind'
    [ "$(cat "$work/docker.log")" = info ] || fail 'output allocation failure ran Docker beyond preflight'
    echo 'PASS worker output allocation failure removes source staging'
}

test_conflicting_workers() {
    if run_make install INSTALL_WORKERS=0 "WORKER_ARTIFACTS=$work/prebuilt workers"; then fail 'explicit disabled bundles accepted artifacts'; fi
    [ ! -e "$BINDIR" ] && [ ! -e "$work/cargo.log" ] || fail 'conflicting options caused installation effects'
    echo 'PASS explicit disabled bundles reject conflicting artifacts before installation'
}

test_worker_production() {
    export INSTALL_TEST_DOCKER_READY=1
    run_make install INSTALL_WORKERS=1 || fail 'explicit portable worker production'
    native_only
    [ -s "$work/docker.log" ] && [ -s "$work/producer.log" ] || fail 'explicit portable worker build not invoked'
    grep -F 'bundle=fixture-bundle' "$work/cargo.log" >/dev/null || fail 'local CLI did not bind produced bundle'
    [ ! -e "$work/produced" ] || fail 'installer retained its temporary producer artifacts'
    echo 'PASS explicit worker production remains available and cleans owned artifacts'
}

# the bundle invokes make install recursively; stop at the first binary check
# after observing the effective Cargo profile and environment in both builds.
test_package_profiles() {
    cat >"$work/commands/uname" <<'EOF'
#!/bin/sh
case "$1" in -s) echo Darwin ;; -m) echo arm64 ;; *) exit 1 ;; esac
EOF
    cat >"$work/commands/lipo" <<'EOF'
#!/bin/sh
exit 90
EOF
    cat >"$fixture/packaging/macos/signing.sh" <<'EOF'
#!/bin/sh
printf '%s\n' '-'
EOF
    chmod +x "$work/commands/uname" "$work/commands/lipo" "$fixture/packaging/macos/signing.sh"
    printf '%s\n' 'cache-output/' >"$XDG_CONFIG_HOME/git/ignore"
    cp "$XDG_CONFIG_HOME/git/ignore" "$work/pre-package ignore"
    if run_make macos-app INSTALL_GIT_IGNORE=1; then fail 'fixture binary check unexpectedly succeeded'; fi
    cmp -s "$work/pre-package ignore" "$XDG_CONFIG_HOME/git/ignore" || fail 'packaging changed global ignores'
    grep -Fx 'build --profile dist -p ev-desk | bundle= | debug= incremental= release_incremental= dist_incremental=' "$work/cargo.log" >/dev/null || fail 'package viewer profile or environment'
    grep -Fx 'build --profile dist -p ev-cli | bundle= | debug= incremental= release_incremental= dist_incremental=' "$work/cargo.log" >/dev/null || fail 'package CLI profile or environment'
    grep -F 'must contain only the native arm64 slice' "$work/stderr" >/dev/null || fail 'package did not reach the fixture binary check'
    rm "$work/commands/uname" "$work/commands/lipo"
    echo 'PASS package viewer and staged CLI use dist without incremental overrides'
}

test_cli_profiles() {
    local profile
    for profile in dev test dist; do
        reset
        run_make install "CLI_PROFILE=$profile" || fail "CLI profile $profile"
        [ -x "$BINDIR/ev" ] || fail "CLI profile $profile did not install an executable"
        echo "PASS CLI profile $profile installs from Cargo's output directory"
    done
}

main() {
    local test
    root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
    work=$(mktemp -d "${TMPDIR:-/tmp}/ev-install-test.XXXXXX")
    trap 'rm -rf "$work"' EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    fixture="$work/source checkout"
    write_fixtures
    export INSTALL_TEST_ROOT="$work"
    export PATH="$work/commands:$PATH"
    export HOME="$work/home" XDG_CONFIG_HOME="$work/xdg config" GIT_CONFIG_GLOBAL="$work/global gitconfig" GIT_CONFIG_NOSYSTEM=1
    unset INSTALL_GIT_IGNORE GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_CONFIG GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS
    mkdir -p "$HOME"
    export BINDIR="$work/installed binaries"
    export CARGO_TARGET_DIR="$work/build target"
    unset INSTALL_WORKERS WORKER_ARTIFACTS INSTALL_TEST_DOCKER_READY EV_WORKER_BUNDLE_ID
    unset CARGO_INCREMENTAL CARGO_PROFILE_RELEASE_INCREMENTAL CARGO_PROFILE_DIST_INCREMENTAL CARGO_PROFILE_RELEASE_DEBUG CLI_PROFILE VIEW_PROFILE
    # test-local-app-install.sh covers the app that macOS adds by default.
    export INSTALL_VIEW=
    for test in test_upgrade_preserves_git_and_scratch test_xdg_git_config test_global_git_ignore test_git_ignore_opt_out_and_unwritable_target \
        test_dev_install test_plain_install test_direct_installer test_prebuilt_workers \
        test_docker_preflight test_worker_job_validation test_worker_output_allocation_failure \
        test_conflicting_workers test_worker_production test_cli_profiles test_package_profiles; do
        reset
        "$test"
    done
}

main "$@"
