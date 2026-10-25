# Install ev

Build ev from a source checkout on macOS or Linux. The default install includes
both the terminal client and the graphical viewer. The same `ev` executable runs
the backend and starts it when a local command needs it.

## Prerequisites

Install Git, Rust through rustup, a C/C++ compiler, CMake, and Make. Cargo uses the
version pinned in `rust-toolchain.toml`; native audio dependencies also compile
during a terminal-only build.

On macOS, install the Xcode command-line tools. Native microphone and desktop
features also need Swift and the relevant macOS permissions; see [Voice](voice.md)
and [Tools](tools.md).

The Linux viewer needs a graphical session and its desktop libraries. GPUI builds
with X11 and Wayland support and uses xkbcommon and fontconfig. A headless server
can skip the viewer entirely.

## Build and install

Run these commands from the repository root:

```sh
make install
export PATH="$HOME/.cargo/bin:$PATH"
ev version
ev help
```

The default destination is `~/.cargo/bin`. The CLI and viewer files are replaced
atomically. An already running backend keeps its existing process.

For a terminal-only or headless installation:

```sh
make install INSTALL_VIEW=
```

To choose a different destination:

```sh
make install BINDIR="$HOME/.local/bin"
export PATH="$HOME/.local/bin:$PATH"
```

The optional validation helper installs with:

```sh
make install INSTALL_VALIDATE=validate-install
```

Keep `ev-view` and `ev-validate` beside `ev`, or make them available on `PATH`.
`ev view` and `ev validate` look beside the CLI first.

## Run a session

Configure credentials and a work model using [Providers](providers.md). Then run
from the directory where the agent should work:

```sh
ev --permissions ask
```

The CLI starts the local backend if it is absent. With `ask` permissions, tools
that declare an effect request approval before execution. The machine default is
`full-access`; choose the permission mode deliberately.

To open a graphical session for the current directory:

```sh
ev view .
```

To send one prompt from a script:

```sh
ev ask 'Explain the test layout'
```

See [Sessions](sessions.md) for resume, queueing, approvals, and detaching. Use
[Configuration](configuration.md) to change profile or state locations.

## Update an installation

Install the new executables first. Then wait for active turns and shells to
finish before replacing the running backend:

```sh
make install
ev sessions --remote local
ev restart
```

`ev restart` refuses to replace a backend with active work. `ev restart --force`
replaces it anyway and interrupts that work. Sessions retain their
journals across a restart, and attached clients reconnect. Detaching a terminal
or closing a viewer window leaves its session running.

A clean CLI build can also replace a different idle local backend when connecting.
A build whose version contains `-dirty` skips that automatic replacement.

## Optional packaging and workers

On macOS, `make macos-app` creates `dist/ev.app` and an archive for the native
architecture. The bundle is ad-hoc signed and is not notarized. This target checks
that bundled executables support macOS 13.0 and link only system libraries.

## Install portable SSH workers

Worker production needs Git and a running Docker daemon. Docker builds the pinned
cross-compilation image and fetches its dependencies. To build all four targets
and include their bundle in a native installation:

```sh
make install INSTALL_WORKERS=1
```

To produce workers separately, run `make workers`. It prints the artifact
directory after the build and target checks succeed. Pass that directory as
`WORKER_ARTIFACTS` when installing.

Prebuilt workers use this directory layout:

```text
workers/linux-amd64/ev
workers/linux-arm64/ev
workers/darwin-amd64/ev
workers/darwin-arm64/ev
```

With `INSTALL_WORKERS` unset, this automatically enables the worker bundle and
requires no Docker:

```sh
make install WORKER_ARTIFACTS="$PWD/workers"
```

All four executables must be present. Do not combine prebuilt artifacts with
`INSTALL_WORKERS=0`. Bundles live in `ev-workers/` next to `ev`; an install
keeps its bundle and the one before, for a server that still runs the
previous `ev`, and removes older ones. See [Remote access](remote.md) to use
the installed bundle.
For isolated native builds and checks, see [Development](development.md).
