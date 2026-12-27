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

# Probe outside the ev checkout, whose own ignore rules would hide an
# exception in the user's global file.
git_ignore_effective() (
    local excludes="$1" probe
    probe=$(mktemp -d "${TMPDIR:-/tmp}/ev-git-ignore.XXXXXX") || return 1
    trap 'rm -rf "$probe"' EXIT
    git -C "$probe" --git-dir="$probe/.git" --work-tree="$probe" init --quiet --template= &&
        git -C "$probe" --git-dir="$probe/.git" --work-tree="$probe" -c "core.excludesFile=$excludes" \
            check-ignore --quiet --no-index -- nested/.ev.local/probe
)

# Git expands ~ and %(prefix) in an explicit global path. Do not use a
# checkout's local setting, or rewrite Git config just to add an ignore rule.
configure_git_ignore() {
    local excludes status=0
    excludes=$(git config --global --includes --path --get core.excludesFile) || status=$?
    case "$status" in
    0) ;;
    1) excludes=${XDG_CONFIG_HOME:-"$HOME/.config"}/git/ignore ;;
    *) return 1 ;;
    esac
    case "$excludes" in
    /*) ;;
    *) return 1 ;; # a relative path can mean a different file in each repo
    esac
    if [ -e "$excludes" ] || [ -L "$excludes" ]; then
        [ -f "$excludes" ] && [ -r "$excludes" ] || return 1
        if grep -Fqx -e '.ev.local/' -e ".ev.local/$(printf '\r')" "$excludes"; then
            git_ignore_effective "$excludes"
            return
        fi
        if [ -s "$excludes" ] && [ -n "$(tail -c 1 "$excludes")" ]; then
            printf '\n.ev.local/\n' >>"$excludes"
            return
        fi
    else
        mkdir -p "$(dirname -- "$excludes")" || return 1
    fi
    printf '%s\n' '.ev.local/' >>"$excludes"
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
    if [ "${INSTALL_GIT_IGNORE:-1}" != 0 ] && ! configure_git_ignore; then
        printf '%s\n' 'ev: could not add .ev.local/ to the Git global ignore; add it manually.' >&2
    fi
    printf 'installed %s\n' "$bin/ev"
}

main "$@"
