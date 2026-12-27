#!/bin/sh
# install the native executable; portable worker production is explicit.
set -eu

PLATFORMS='linux-amd64 linux-arm64 darwin-amd64 darwin-arm64'

die() {
    local status="$1"
    echo "$2" >&2
    exit "$status"
}

# sets build_workers from INSTALL_WORKERS and the supplied artifacts.
resolve_workers() {
    build_workers=0
    case "${INSTALL_WORKERS-}" in
    1 | yes | true)
        if [ -z "$artifacts" ]; then build_workers=1; fi
        ;;
    '') ;;
    0 | no | false)
        [ -z "$artifacts" ] || die 2 'WORKER_ARTIFACTS conflicts with disabled INSTALL_WORKERS'
        ;;
    *) die 2 'INSTALL_WORKERS must be 1, 0, or empty' ;;
    esac
}

# fail before any build or install effect.
preflight() {
    local platform
    if [ "$build_workers" = 1 ]; then
        command -v docker >/dev/null 2>&1 ||
            die 1 'INSTALL_WORKERS=1 requires Docker; omit it for a native install'
        docker info >/dev/null 2>&1 ||
            die 1 'Docker is unavailable; start it or omit INSTALL_WORKERS=1 for a native install'
    fi
    if [ -n "$artifacts" ]; then
        for platform in $PLATFORMS; do
            [ -f "$artifacts/$platform/ev" ] || die 1 "missing worker artifact: $artifacts/$platform/ev"
        done
    fi
}

worker_bundle() {
    cargo run --quiet --release -p ev-remote --bin ev-worker-bundle -- "$@"
}

cleanup() {
    if [ -n "$auto_artifacts" ]; then rm -rf "$auto_artifacts"; fi
    if [ -n "$stage" ]; then rm -f "$stage"; fi
}

# prints the bundle id; the installed ev embeds it to find its workers.
create_bundle() {
    local platform
    set --
    for platform in $PLATFORMS; do
        set -- "$@" "$platform=$artifacts/$platform/ev"
    done
    worker_bundle "$bin" "$@"
}

main() {
    local root target profile bundle=
    root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
    cd "$root"
    [ "$#" = 0 ] || die 2 'usage: scripts/install.sh'
    artifacts=${WORKER_ARTIFACTS:-}
    auto_artifacts=
    stage=
    resolve_workers
    preflight

    bin=${BINDIR:-"$HOME/.cargo/bin"}
    target=${CARGO_TARGET_DIR:-target}
    profile=${CLI_PROFILE:-release}
    mkdir -p "$bin"
    bin=$(CDPATH= cd -- "$bin" && pwd)
    trap cleanup EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    if [ "$build_workers" = 1 ]; then
        artifacts=$(scripts/build-workers.sh)
        auto_artifacts=$artifacts
    fi
    if [ -n "$artifacts" ]; then bundle=$(create_bundle); fi
    EV_WORKER_BUNDLE_ID="$bundle" cargo build --profile "$profile" -p ev-cli
    # Cargo uses debug/ for both built-in development profiles.
    case "$profile" in dev | test) profile=debug ;; esac
    stage=$(mktemp "$bin/.ev-install.XXXXXX")
    install -m 0755 "$target/$profile/ev" "$stage"
    mv -f "$stage" "$bin/ev"
    # only an installed ev may retire the bundles before its own.
    if [ -n "$bundle" ]; then worker_bundle --prune "$bin" "$bundle"; fi
    printf 'installed %s\n' "$bin/ev"
}

main "$@"
