# disposable X11/AT-SPI acceptance environment; no host desktop is mounted.
FROM rust:1.99.0-bookworm@sha256:114c7a4425406451c2866b6aafe69fe29b1b298832db1277d411ac73c82d04d6
RUN rustup toolchain install 1.99.1 --profile minimal --component clippy --component rustfmt
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    xvfb dbus-x11 at-spi2-core python3-gi gir1.2-gtk-3.0 python3-pyqt6 \
    openbox x11-utils xauth pkg-config libasound2-dev cmake libssl-dev ca-certificates \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_TOOLCHAIN=1.99.1 CARGO_TARGET_DIR=/build
WORKDIR /work
