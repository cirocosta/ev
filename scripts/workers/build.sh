#!/bin/sh
# runs only inside the pinned cross image; all writable paths belong to the task.
set -eu

export RUSTUP_HOME=/cache/rustup CARGO_HOME=/cache/cargo CARGO_TARGET_DIR=/cache/target
export CARGO_ZIGBUILD_CACHE_DIR=/cache/zigbuild XDG_CACHE_HOME=/cache/xdg ZIG_GLOBAL_CACHE_DIR=/cache/zig-global ZIG_LOCAL_CACHE_DIR=/cache/zig-local
export EV_WORKER_BUNDLE_ID= MACOSX_DEPLOYMENT_TARGET=13.0
# a worker must never inherit CPU tuning or a parent installation's bundle ID.
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_TARGET CFLAGS CXXFLAGS LDFLAGS

die() {
    echo "$1" >&2
    exit 1
}

# clean_workspace [TARGET]: drop workspace artifacts, keep registry dependencies.
clean_workspace() {
    local target="${1:-}" manifest name
    set --
    for manifest in crates/*/Cargo.toml; do
        name=$(awk -F '"' '/^name[[:space:]]*=/ { print $2; exit }' "$manifest")
        [ -n "$name" ] || die "missing package name: $manifest"
        set -- "$@" -p "$name"
    done
    if [ -n "$target" ]; then set -- "$@" --target "$target"; fi
    cargo clean --release "$@"
}

# build_worker NAME TARGET CPU: cross compile ev and verify it before publishing.
build_worker() {
    local name="$1" target="$2" cpu="$3"
    local executable="/cache/target/$target/release/ev"
    clean_workspace "$target"
    cargo zigbuild --locked --release -p ev-cli --target "$target" \
        --config "target.$target.rustflags=['-C','target-cpu=$cpu']"
    /cache/target/release/ev-worker-bundle --check-target "$name" "$executable"
    mkdir -p "/output/$name"
    install -m 0555 "$executable" "/output/$name/ev"
}

main() {
    local channel
    # one cache owner prevents a second snapshot from replacing workspace rlibs
    # between the helper and target builds. registry dependencies remain reusable.
    exec 9>/cache/workers.lock
    flock 9
    channel=$(awk -F '"' '/^[[:space:]]*channel[[:space:]]*=/ { print $2; exit }' rust-toolchain.toml)
    [ -n "$channel" ] || die 'rust-toolchain.toml has no channel'
    rustup toolchain install "$channel" --profile minimal --no-self-update
    rustup target add --toolchain "$channel" x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin
    clean_workspace
    cargo build --locked --release -p ev-remote --bin ev-worker-bundle
    build_worker linux-amd64 x86_64-unknown-linux-musl x86-64
    build_worker linux-arm64 aarch64-unknown-linux-musl generic
    build_worker darwin-amd64 x86_64-apple-darwin x86-64
    build_worker darwin-arm64 aarch64-apple-darwin apple-m1
    cd /output
    sha256sum linux-amd64/ev linux-arm64/ev darwin-amd64/ev darwin-arm64/ev >SHA256SUMS
    printf '{"source_sha256":"%s","rust":"%s","cross_base":"sha256:d8313491ec5798de0633fdc1c5753761bff79967bea69076020dc78121b2cca8","macos_minimum":"13.0","linux_libc":"static musl"}\n' "$EV_WORKER_SOURCE" "$channel" >build.json
}

main "$@"
