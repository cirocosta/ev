#!/usr/bin/env bash
# build a coherent source snapshot into four verified portable Rust workers.
set -euo pipefail
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
cache=${EV_WORKER_CACHE:-"$root/.agi.local/workers"}
output=${WORKER_OUTPUT:-"${CARGO_TARGET_DIR:-target}/worker-artifacts"}
jobs=${WORKER_JOBS:-4}
case "$jobs" in ''|*[!0-9]*|0) echo 'WORKER_JOBS must be a positive integer' >&2; exit 2;; esac
command -v docker >/dev/null || { echo 'portable workers require Docker; install it or use INSTALL_WORKERS= for a native-only install' >&2; exit 1; }
docker info >/dev/null 2>&1 || { echo 'Docker is unavailable; start it or use INSTALL_WORKERS= for a native-only install' >&2; exit 1; }
mkdir -p "$cache" "$output"
cache=$(CDPATH= cd -- "$cache" && pwd)
output=$(CDPATH= cd -- "$output" && pwd)
source_stage=$(mktemp -d "$cache/source.XXXXXX")
artifacts=$(mktemp -d "$output/workers.XXXXXX")
container="ev-workers-$$-$(basename "$source_stage")"
keep=0
cleanup() {
    docker rm -f "$container" >/dev/null 2>&1 || true
    rm -rf "$source_stage"
    if [ "$keep" = 0 ]; then rm -rf "$artifacts"; fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -p "$source_stage/source" "$cache/cargo" "$cache/rustup" "$cache/home" "$cache/target" "$cache/xdg" "$cache/zig-global" "$cache/zig-local" "$cache/zigbuild"
# the container has no Git credentials, so a private git dependency, such
# as ev's gpui fork, comes from this machine's cargo cache when it holds
# the locked commit; cargo then does not fetch it.
host_git=${CARGO_HOME:-$HOME/.cargo}/git/db
sed -n 's|^source = "git+[^?#]*/\([^/?#]*\)[?#].*#\([0-9a-f]*\)"$|\1 \2|p' Cargo.lock | sort -u |
while read -r repository commit; do
    for db in "$host_git/${repository%.git}"-*; do
        git -C "$db" cat-file -e "$commit^{commit}" 2>/dev/null || continue
        cached="$cache/cargo/git/db/${db##*/}"
        git -C "$cached" cat-file -e "$commit^{commit}" 2>/dev/null && continue
        rm -rf "$cached"
        mkdir -p "$cache/cargo/git/db"
        cp -a "$db" "$cached"
    done
done
# include tracked and new Rust inputs, omit ignored scratch state and deleted files.
# one snapshot prevents concurrent edits from producing workers with mixed sources.
git ls-files --cached --others --exclude-standard -z |
while IFS= read -r -d '' path; do
    case "$path" in Cargo.toml|Cargo.lock|rust-toolchain.toml|.cargo/*|crates/*)
        if [ -e "$path" ] || [ -L "$path" ]; then printf '%s\0' "$path"; fi;;
    esac
done > "$source_stage/files"
tar --null -T "$source_stage/files" -cf "$source_stage/source.tar"
tar -xf "$source_stage/source.tar" -C "$source_stage/source"
if command -v sha256sum >/dev/null 2>&1; then
    source_hash=$(sha256sum "$source_stage/source.tar")
else
    source_hash=$(shasum -a 256 "$source_stage/source.tar")
fi
source_hash=${source_hash%% *}
# workspace package paths form part of Cargo's cache identity. Reusing /io for
# older/newer immutable snapshots can otherwise pass timestamp freshness checks.
source_root="/io/$source_hash"
build=$(git describe --always --dirty)
cp scripts/workers/build.sh "$source_stage/build-workers.sh"
# the container has no Git credentials; fetch private Git dependencies, such
# as the gpui fork, into its Cargo home here with the host's.
CARGO_HOME="$cache/cargo" cargo fetch --locked --manifest-path "$source_stage/source/Cargo.toml" >&2
image=ev-workers-cross:d8313491ec57
# the Dockerfile pins the base index digest; the thin layer adds CMake for Opus.
docker build --pull=false --file scripts/workers/Dockerfile --tag "$image" scripts/workers >&2
docker run --rm --name "$container" --user "$(id -u):$(id -g)" \
    --cpus "$jobs" --memory 8g --pids-limit 1024 \
    --mount "type=bind,source=$source_stage/source,target=$source_root,readonly" \
    --mount "type=bind,source=$cache,target=/cache" \
    --mount "type=bind,source=$artifacts,target=/output" \
    --mount "type=bind,source=$source_stage/build-workers.sh,target=/build-workers,readonly" \
    --workdir "$source_root" --env "CARGO_BUILD_JOBS=$jobs" --env "EV_WORKER_SOURCE=$source_hash" --env "EV_BUILD_OVERRIDE=$build" \
    "$image" sh /build-workers >&2
keep=1
printf '%s\n' "$artifacts"
