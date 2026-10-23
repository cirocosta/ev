#!/bin/sh
# publish an optional immutable worker bundle before replacing the local binary.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
bin=${BINDIR:-"$HOME/.cargo/bin"}
target=${CARGO_TARGET_DIR:-target}
mkdir -p "$bin"
bin=$(CDPATH= cd -- "$bin" && pwd)
bundle=
if [ -n "${WORKER_ARTIFACTS:-}" ]; then
    artifacts=$WORKER_ARTIFACTS
    bundle=$(cargo run --quiet --release -p ev-remote --bin ev-worker-bundle -- "$bin" \
        "linux-amd64=$artifacts/linux-amd64/ev" \
        "linux-arm64=$artifacts/linux-arm64/ev" \
        "darwin-amd64=$artifacts/darwin-amd64/ev" \
        "darwin-arm64=$artifacts/darwin-arm64/ev")
fi
EV_WORKER_BUNDLE_ID="$bundle" cargo build --release -p ev-cli
stage=$(mktemp "$bin/.ev-install.XXXXXX")
trap 'rm -f "$stage"' EXIT HUP INT TERM
install -m 0755 "$target/release/ev" "$stage"
mv -f "$stage" "$bin/ev"
printf 'installed %s\n' "$bin/ev"
