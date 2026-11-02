#!/bin/sh
# runs only inside the pinned cross image; all writable paths belong to the task.
set -eu
export RUSTUP_HOME=/cache/rustup CARGO_HOME=/cache/cargo CARGO_TARGET_DIR=/cache/target
export CARGO_ZIGBUILD_CACHE_DIR=/cache/zigbuild XDG_CACHE_HOME=/cache/xdg ZIG_GLOBAL_CACHE_DIR=/cache/zig-global ZIG_LOCAL_CACHE_DIR=/cache/zig-local
export EV_WORKER_BUNDLE_ID= MACOSX_DEPLOYMENT_TARGET=13.0
# one cache owner prevents a second snapshot from replacing workspace rlibs
# between the helper and target builds. registry dependencies remain reusable.
exec 9>/cache/workers.lock
flock 9
clean_workspace() {
    worker_clean_target=${1:-}
    set --
    for worker_manifest in crates/*/Cargo.toml; do
        worker_package_name=$(awk -F '"' '/^name[[:space:]]*=/ { print $2; exit }' "$worker_manifest")
        [ -n "$worker_package_name" ] || {
            echo "missing package name: $worker_manifest" >&2
            exit 1
        }
        set -- "$@" -p "$worker_package_name"
    done
    if [ -n "$worker_clean_target" ]; then set -- "$@" --target "$worker_clean_target"; fi
    cargo clean --release "$@"
}
# a worker must never inherit CPU tuning or a parent installation's bundle ID.
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_TARGET CFLAGS CXXFLAGS LDFLAGS
channel=$(awk -F '"' '/^[[:space:]]*channel[[:space:]]*=/ { print $2; exit }' rust-toolchain.toml)
[ -n "$channel" ] || {
    echo 'rust-toolchain.toml has no channel' >&2
    exit 1
}
rustup toolchain install "$channel" --profile minimal --no-self-update
rustup target add --toolchain "$channel" x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin
clean_workspace
cargo build --locked --release -p ev-remote --bin ev-worker-bundle
check=/cache/target/release/ev-worker-bundle
for binding in \
    linux-amd64:x86_64-unknown-linux-musl:x86-64 \
    linux-arm64:aarch64-unknown-linux-musl:generic \
    darwin-amd64:x86_64-apple-darwin:x86-64 \
    darwin-arm64:aarch64-apple-darwin:apple-m1; do
    name=${binding%%:*}
    rest=${binding#*:}
    target=${rest%%:*}
    cpu=${rest#*:}
    clean_workspace "$target"
    cargo zigbuild --locked --release -p ev-cli --target "$target" \
        --config "target.$target.rustflags=['-C','target-cpu=$cpu']"
    executable="/cache/target/$target/release/ev"
    "$check" --check-target "$name" "$executable"
    mkdir -p "/output/$name"
    install -m 0555 "$executable" "/output/$name/ev"
done
cd /output
sha256sum linux-amd64/ev linux-arm64/ev darwin-amd64/ev darwin-arm64/ev >SHA256SUMS
printf '{"source_sha256":"%s","rust":"%s","cross_base":"sha256:d8313491ec5798de0633fdc1c5753761bff79967bea69076020dc78121b2cca8","macos_minimum":"13.0","linux_libc":"static musl"}\n' "$EV_WORKER_SOURCE" "$channel" >build.json
