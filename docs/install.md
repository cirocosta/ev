# Install

Build ev from a source checkout on macOS or Linux. Run the commands below from
the repository root. The CLI is Go; the viewer and visual helpers are Rust.

## Prerequisites

- Go 1.27.1 or newer, as specified in [go.mod](../go.mod).
- Git and Make. Configured projects also require Git on the executing server.
- Rust and Cargo for the viewer, `ev-validate`, and `ev-mermaid`.
  [rust-toolchain.toml](../view/rust-toolchain.toml) selects the Rust toolchain.
- On macOS, the Xcode command line tools for native builds.

On Debian or Ubuntu, the viewer needs these build packages:

```sh
sudo apt-get install build-essential pkg-config libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
```

A headless `ev-validate` build needs Rust and a C linker, but not the GUI
libraries. `build-essential` supplies the default Linux linker toolchain.

## Install binaries

```sh
make install
```

This installs `ev` and its SSH worker bundle in Go's install directory. With
Cargo on `PATH`, it also installs `ev-validate`; on macOS it installs `ev-view`.
On Linux, add the viewer explicitly:

```sh
make view-install
```

To install only the terminal client and worker bundle:

```sh
make install INSTALL_VIEW= INSTALL_VALIDATE=
```

Find the destination with `go env GOBIN`. If that is empty, use
`$(go env GOPATH)/bin`. Add the destination to your shell's `PATH`, then check:

```sh
ev version
ev help
```

The worker bundle lets ev install an SSH worker without Go on the remote host.
It contains Go binaries for Linux and macOS on amd64 and arm64, not the optional
Rust helpers. See [remote machines](remote.md).

## Authenticate and start

Configure credentials on the machine that will run the session. For the default
Codex provider, install the [Codex CLI](https://learn.chatgpt.com/docs/codex/cli)
and authenticate with your ChatGPT subscription there:

```sh
codex login
ev --permissions ask "explain this directory"
```

`codex` is a separate prerequisite, not installed by `make install`.
See [providers](providers.md) for other providers and credential sources.

The local server starts on demand. To open the viewer after installation:

```sh
ev view
```

Use [sessions](sessions.md) for terminal controls and [viewer](viewer.md) for
window controls. `ev stop` stops the local server, including its running work;
it is not the command for merely closing a window.

## Build without installing

```sh
make build
bin/ev version
```

`make build` needs Cargo because it also builds `bin/ev-validate`. For a Go-only
binary:

```sh
go build -o bin/ev ./cmd/ev
```

This direct build does not create the worker bundle. Use `make install` for
SSH worker setup. Install the headless validator later with
`make validate-install`; install the diagram CLI with `make mermaid-install`.

## Local macOS app bundle

On macOS, build a Finder-launchable bundle without replacing installed copies:

```sh
make macos-app MACOS_VERSION=0.1.0 MACOS_BUILD=1
make macos-test
open dist/ev.app
```

The target creates an ad-hoc signed app and a ZIP for the host architecture.
It does not sign with Developer ID, notarize, or publish a download. The bundle
requires macOS 13 or newer. Do not treat a locally built archive as a signed
public release.

Finder does not inherit your interactive shell's configuration. Provider CLIs,
Git, and other tools must be available to the process that starts the server.
The bundle reuses a compatible running server; it does not replace that server
merely because its own build differs.

Packaging scripts live in [packaging/macos](../packaging/macos). To regenerate
the icon, install `rsvg-convert` and run `make macos-icon`; normal builds use the
checked-in icon. [CONTRIBUTING.md](../CONTRIBUTING.md) covers development checks
and scratch installations.
