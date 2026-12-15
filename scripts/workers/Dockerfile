# cargo-zigbuild 0.23.4, Zig 0.16.0 and the macOS 11.3 SDK.
# pin the multi-architecture index so registry tag changes cannot alter workers.
FROM ghcr.io/rust-cross/cargo-zigbuild@sha256:d8313491ec5798de0633fdc1c5753761bff79967bea69076020dc78121b2cca8
RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake file git util-linux \
    && rm -rf /var/lib/apt/lists/*
