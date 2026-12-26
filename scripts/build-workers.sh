#!/usr/bin/env bash
# build a coherent source snapshot into four verified portable Rust workers.
set -euo pipefail

# the Dockerfile pins the base index digest; the build layer adds CMake and Git.
readonly IMAGE=ev-workers-cross:d8313491ec57

die() {
    local status=$1
    echo "$2" >&2
    exit "$status"
}

check_prerequisites() {
    [[ $jobs =~ ^[0-9]*[1-9][0-9]*$ ]] || die 2 'WORKER_JOBS must be a positive integer'
    command -v docker >/dev/null ||
        die 1 'portable workers require Docker; install it or use INSTALL_WORKERS= for a native-only install'
    docker info >/dev/null 2>&1 ||
        die 1 'Docker is unavailable; start it or use INSTALL_WORKERS= for a native-only install'
}

cleanup() {
    if [ -n "$container" ]; then docker rm -f "$container" >/dev/null 2>&1 || true; fi
    rm -rf "$source_stage"
    if [ "$keep" = 0 ] && [ -n "$artifacts" ]; then rm -rf "$artifacts"; fi
}

# include tracked and new Rust inputs, omit ignored scratch state and deleted files.
# one snapshot prevents concurrent edits from producing workers with mixed sources.
list_sources() {
    local path
    git ls-files --cached --others --exclude-standard -z |
        while IFS= read -r -d '' path; do
            case "$path" in Cargo.toml | Cargo.lock | rust-toolchain.toml | .cargo/* | crates/*)
                if [ -e "$path" ] || [ -L "$path" ]; then printf '%s\0' "$path"; fi
                ;;
            esac
        done
}

sha256() {
    local sum
    if command -v sha256sum >/dev/null 2>&1; then
        sum=$(sha256sum "$1") || return
    else
        sum=$(shasum -a 256 "$1") || return
    fi
    printf '%s\n' "${sum%% *}"
}

# fetch the locked revision on the host. the container gets a read-only
# git repository and never needs the host's private GitHub credentials.
stage_toolkit() {
    local rev
    rev=$(sed -n 's|^source = "git+https://github.com/cirocosta/ev-ui.git?.*#\([0-9a-f]*\)"$|\1|p' "$source_stage/source/Cargo.lock" | sort -u)
    [[ $rev =~ ^[0-9a-f]{40}$ ]] || die 1 'expected one locked ev-ui revision'
    git init --quiet --bare "$source_stage/toolkit.git"
    git -C "$source_stage/toolkit.git" fetch --quiet --no-tags \
        https://github.com/cirocosta/ev-ui.git "$rev:refs/heads/toolkit"
}

# build_in_container SOURCE_HASH: only the cache and output are writable inside.
build_in_container() {
    local source_hash=$1 build
    # workspace package paths form part of Cargo's cache identity. Reusing /io for
    # older/newer immutable snapshots can otherwise pass timestamp freshness checks.
    local source_root="/io/$source_hash"
    build=$(git describe --always --dirty)
    cp scripts/workers/build.sh "$source_stage/build-workers.sh"
    docker build --pull=false --file scripts/workers/Dockerfile --tag "$IMAGE" scripts/workers >&2
    docker run --rm --name "$container" --user "$(id -u):$(id -g)" \
        --cpus "$jobs" --memory 8g --pids-limit 1024 \
        --mount "type=bind,source=$source_stage/source,target=$source_root,readonly" \
        --mount "type=bind,source=$source_stage/toolkit.git,target=/toolkit.git,readonly" \
        --env GIT_CONFIG_COUNT=1 --env GIT_CONFIG_KEY_0=url.file:///toolkit.git.insteadOf \
        --env GIT_CONFIG_VALUE_0=https://github.com/cirocosta/ev-ui.git \
        --mount "type=bind,source=$cache,target=/cache" \
        --mount "type=bind,source=$artifacts,target=/output" \
        --mount "type=bind,source=$source_stage/build-workers.sh,target=/build-workers,readonly" \
        --workdir "$source_root" --env "CARGO_BUILD_JOBS=$jobs" --env "EV_WORKER_SOURCE=$source_hash" --env "EV_BUILD_OVERRIDE=$build" \
        "$IMAGE" sh /build-workers >&2
}

main() {
    local root output hash
    root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
    cd "$root"
    cache=${EV_WORKER_CACHE:-"$root/.agi.local/workers"}
    output=${WORKER_OUTPUT:-"${CARGO_TARGET_DIR:-target}/worker-artifacts"}
    jobs=${WORKER_JOBS:-4}
    check_prerequisites
    mkdir -p "$cache" "$output"
    cache=$(CDPATH= cd -- "$cache" && pwd)
    output=$(CDPATH= cd -- "$output" && pwd)
    source_stage=$(mktemp -d "$cache/source.XXXXXX")
    artifacts= container= keep=0
    trap cleanup EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    artifacts=$(mktemp -d "$output/workers.XXXXXX")
    container="ev-workers-$$-$(basename "$source_stage")"
    mkdir -p "$source_stage/source" "$cache"/{cargo,rustup,home,target,xdg,zig-global,zig-local,zigbuild}
    list_sources >"$source_stage/files"
    tar --null -T "$source_stage/files" -cf "$source_stage/source.tar"
    tar -xf "$source_stage/source.tar" -C "$source_stage/source"
    stage_toolkit
    hash=$(sha256 "$source_stage/source.tar")
    build_in_container "$hash"
    keep=1
    printf '%s\n' "$artifacts"
}

main "$@"
