#!/bin/sh
# build and publish verified workers before replacing the local executable.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
bin=${BINDIR:-"$HOME/.cargo/bin"}
target=${CARGO_TARGET_DIR:-target}
mkdir -p "$bin"
bin=$(CDPATH= cd -- "$bin" && pwd)
bundle=
artifacts=${WORKER_ARTIFACTS:-}
auto_artifacts=
case "${INSTALL_WORKERS-1}" in
    1|yes|true)
        if [ -z "$artifacts" ]; then
            artifacts=$(scripts/build-workers.sh)
            auto_artifacts=$artifacts
        fi;;
    ''|0|no|false)
        [ -z "$artifacts" ] || { echo 'WORKER_ARTIFACTS conflicts with disabled INSTALL_WORKERS' >&2; exit 2; };;
    *) echo 'INSTALL_WORKERS must be 1 or empty' >&2; exit 2;;
esac
cleanup() {
    if [ -n "$auto_artifacts" ]; then rm -rf "$auto_artifacts"; fi
    if [ -n "${stage:-}" ]; then rm -f "$stage"; fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
if [ -n "$artifacts" ]; then
    bundle=$(cargo run --quiet --release -p ev-remote --bin ev-worker-bundle -- "$bin" \
        "linux-amd64=$artifacts/linux-amd64/ev" \
        "linux-arm64=$artifacts/linux-arm64/ev" \
        "darwin-amd64=$artifacts/darwin-amd64/ev" \
        "darwin-arm64=$artifacts/darwin-arm64/ev")
fi
EV_WORKER_BUNDLE_ID="$bundle" cargo build --release -p ev-cli
stage=$(mktemp "$bin/.ev-install.XXXXXX")
install -m 0755 "$target/release/ev" "$stage"
mv -f "$stage" "$bin/ev"
printf 'installed %s\n' "$bin/ev"
