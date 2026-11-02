#!/bin/sh
# install the native executable; portable worker production is explicit.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
[ "$#" -le 1 ] || {
    echo 'usage: scripts/install.sh [--check]' >&2
    exit 2
}
case "${1-}" in '' | --check) ;; *)
    echo 'usage: scripts/install.sh [--check]' >&2
    exit 2
    ;;
esac
bundle=
artifacts=${WORKER_ARTIFACTS:-}
auto_artifacts=
build_workers=0
case "${INSTALL_WORKERS-}" in
1 | yes | true)
    if [ -z "$artifacts" ]; then build_workers=1; fi
    ;;
'') ;;
0 | no | false)
    [ -z "$artifacts" ] || {
        echo 'WORKER_ARTIFACTS conflicts with disabled INSTALL_WORKERS' >&2
        exit 2
    }
    ;;
*)
    echo 'INSTALL_WORKERS must be 1, 0, or empty' >&2
    exit 2
    ;;
esac
if [ "$build_workers" = 1 ]; then
    command -v docker >/dev/null 2>&1 || {
        echo 'INSTALL_WORKERS=1 requires Docker; omit it for a native install' >&2
        exit 1
    }
    docker info >/dev/null 2>&1 || {
        echo 'Docker is unavailable; start it or omit INSTALL_WORKERS=1 for a native install' >&2
        exit 1
    }
fi
if [ -n "$artifacts" ]; then
    for platform in linux-amd64 linux-arm64 darwin-amd64 darwin-arm64; do
        [ -f "$artifacts/$platform/ev" ] || {
            echo "missing worker artifact: $artifacts/$platform/ev" >&2
            exit 1
        }
    done
fi
[ "${1-}" != --check ] || exit 0
bin=${BINDIR:-"$HOME/.cargo/bin"}
target=${CARGO_TARGET_DIR:-target}
profile=${CLI_PROFILE:-release}
mkdir -p "$bin"
bin=$(CDPATH= cd -- "$bin" && pwd)
cleanup() {
    if [ -n "$auto_artifacts" ]; then rm -rf "$auto_artifacts"; fi
    if [ -n "${stage:-}" ]; then rm -f "$stage"; fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
if [ "$build_workers" = 1 ]; then
    artifacts=$(scripts/build-workers.sh)
    auto_artifacts=$artifacts
fi
if [ -n "$artifacts" ]; then
    bundle=$(cargo run --quiet --release -p ev-remote --bin ev-worker-bundle -- "$bin" \
        "linux-amd64=$artifacts/linux-amd64/ev" \
        "linux-arm64=$artifacts/linux-arm64/ev" \
        "darwin-amd64=$artifacts/darwin-amd64/ev" \
        "darwin-arm64=$artifacts/darwin-arm64/ev")
fi
EV_WORKER_BUNDLE_ID="$bundle" cargo build --profile "$profile" -p ev-cli
# Cargo uses debug/ for both built-in development profiles.
case "$profile" in dev | test) profile=debug ;; esac
stage=$(mktemp "$bin/.ev-install.XXXXXX")
install -m 0755 "$target/$profile/ev" "$stage"
mv -f "$stage" "$bin/ev"
if [ -n "$bundle" ]; then
    # only an installed ev may retire the bundles before its own.
    cargo run --quiet --release -p ev-remote --bin ev-worker-bundle -- --prune "$bin" "$bundle"
fi
printf 'installed %s\n' "$bin/ev"
