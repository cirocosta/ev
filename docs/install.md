# Install

Build ev from a source checkout on macOS or Linux. All application code is Rust.
Run commands from the repository root.

## Prerequisites

- Rust and Cargo. [rust-toolchain.toml](../rust-toolchain.toml) selects the toolchain.
- Git, Make, a C compiler, and CMake. Bundled Opus builds from C sources.
- On macOS, Xcode command line tools and Swift for native helpers.

Docker is needed only when explicitly building portable SSH workers.

On macOS, install CMake if it is missing:

```sh
brew install cmake
```

On Debian or Ubuntu, install the build tools and viewer libraries:

```sh
sudo apt-get install build-essential cmake pkg-config libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
```

The terminal client and headless validator do not require the GUI libraries.

## Install binaries

```sh
make install
```

This installs `ev` and `ev-view` for the local machine in `~/.cargo/bin`.
Set `BINDIR` to choose another destination. The default install does not build
portable workers or the standalone validator, and does not require Docker.

On a headless machine, install only the terminal executable:

```sh
make install INSTALL_VIEW=
```

Add the destination to `PATH`, then check:

```sh
ev version
ev help
```

The installer replaces the executable atomically. It does not stop a running
server. Use private installation and state paths when testing a branch; see
[Contributing](../CONTRIBUTING.md).

## Portable SSH workers

Explicitly include an immutable worker bundle for Linux and macOS on both
x86-64 and ARM64:

```sh
make install INSTALL_WORKERS=1
```

The build uses a pinned Docker cross toolchain, static musl on
Linux, and a macOS 13.0 deployment target. The first build downloads the toolchain
and compiles all four workers. It needs more disk space and time than a native
build. Subsequent builds reuse `.agi.local/workers`; set `EV_WORKER_CACHE` to use
another cache directory and `WORKER_JOBS` to change the default four build jobs.

Use `make workers` to build the artifacts without installing them. The command
prints the output directory. You can also supply existing workers in this layout:

```text
workers/linux-amd64/ev
workers/linux-arm64/ev
workers/darwin-amd64/ev
workers/darwin-arm64/ev
```

Rust targets are `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`,
`x86_64-apple-darwin`, and `aarch64-apple-darwin`. Cross builds also need a target
linker and platform SDK; installing a Rust target alone does not supply them.
Build the CLI package with an empty `EV_WORKER_BUNDLE_ID` for worker artifacts.

Publish the bundle and bind the local executable to it:

```sh
make install WORKER_ARTIFACTS="$PWD/workers"
```

The manifest binds exact worker bytes. Installation verifies all artifacts before
publishing the bundle, then builds the local executable with its bundle identity.
Supplying `WORKER_ARTIFACTS` enables the bundle without Docker or an additional
flag. With neither worker option, the native executable has no bundled workers;
it can still connect to configured workers. `INSTALL_WORKERS=0` explicitly
disables bundles and conflicts with `WORKER_ARTIFACTS`. The installer checks
worker options and Docker availability before installing the viewer. See
[remote machines](remote.md) for connection and trust behavior.

## Authenticate and start

Configure credentials on the machine that executes the session. The default
provider reads the separate Codex CLI login. Other credential sources and providers
are described in [Providers](providers.md).

```sh
codex login
ev --permissions ask "explain this directory"
ev view
```

The local server starts on demand. `ev stop` stops the server and its work; closing
a client only detaches it. See [Sessions](sessions.md) for terminal controls.

## Build without installing

```sh
make build
bin/ev version
```

For just the executable:

```sh
cargo build --release -p ev-cli
target/release/ev version
```

Install the validator with `make validate-install` and the standalone diagram CLI
with `make mermaid-install`.

## Local macOS app bundle

On macOS:

```sh
make macos-app MACOS_VERSION=0.1.0 MACOS_BUILD=1
make macos-test
```

The target stages a private install and creates an ad-hoc signed app and ZIP for
the native architecture. It does not notarize or publish a download. Set
`INSTALL_WORKERS=1` to include portable workers, or supply `WORKER_ARTIFACTS` to
reuse existing workers. Packaging checks verify
the declared deployment target and dependencies; Linux checks cannot establish
native macOS compatibility.

Finder does not inherit interactive shell configuration. Git and provider CLIs
must be available to the server process. Scripts and the app metadata live in
[packaging/macos](../packaging/macos).
