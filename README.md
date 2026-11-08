<p align="center">
  <img src="packaging/macos/ev.svg" width="128" height="128"
    alt="ev app icon: paper layered into amber and ink by a wave">
</p>

# ev

The ev coding agent uses a large language model to read and change code
and run commands for you. Each session is one unit of agent work and lives
on a server, so work continues after you close your terminal or the viewer,
ev's native macOS desktop app. Start with
[Getting started](docs/getting-started.md) for your first session, or
[Viewer overview](docs/ev-view/README.md) for the viewer.

The ev server owns each session and keeps its journal: an append-only,
durable record of messages, tool calls, and approvals. A client, such as
the terminal interface or the viewer, displays session events and submits
requests to the server. Closing a client leaves the session running.

```mermaid
flowchart LR
    T["Terminal client"] -->|requests| S["ev server"]
    V["Desktop viewer"] -->|requests| S
    S -->|events| T
    S -->|events| V
    S -->|records work| J["Session journal"]
```

The journal implementation is in
[journal.rs](crates/ev-session/src/journal.rs).

## Features

- Detachable [Sessions](docs/sessions.md): start from the terminal and
  reconnect from another client without stopping the work.
- The viewer, with columns and tabs for working on several sessions side
  by side. Read [Viewer overview](docs/ev-view/README.md) for the viewer and
  [ev-gui overview](docs/ev-gui/README.md) for its user interface framework.
- Git inputs, named sources copied from Git repositories, that give each
  session its own workspace checkout. Read [Inputs](docs/sessions.md#inputs).
- [Remote machines and pods](docs/remote.md) for running work on other hosts
  or in a pod: a separate place where the session's shell and file tools
  run, such as a Kubernetes pod, a Docker container, or a directory on a
  Linux machine reached over Secure Shell (SSH).
- [Session tools](docs/tools.md), capabilities the model can use to work
  with files, run shell commands, and interact with a browser.
  [Skills](docs/tools.md#skills) are directories with a `SKILL.md` that a
  session can load for task instructions.
- External tools through Model Context Protocol (MCP), configured as
  [MCP servers](docs/mcp.md), and native desktop tools for
  [Computer control](docs/computer.md).
- [Subagents](docs/subagents.md): delegate work to child sessions through
  the `subagent` tool.
- Voice input in the [Composer](docs/ev-view/composer.md), the viewer's
  message input, and computer-wide [Dictation](docs/ev-view/dictation.md)
  into other apps.

The tools a session offers depend on where it runs (on the server's
machine or in a pod) and on its model provider. Check
[Tool availability](docs/tools.md#tool-availability) before you pick
either one.

## Platforms

| Component | Platforms |
| --- | --- |
| `ev` command-line interface (CLI) and server | macOS, Linux |
| Desktop viewer | macOS |

## Build and install

Install [Git](https://git-scm.com/downloads),
[Make](https://www.gnu.org/software/make/), a C and C++ compiler such as
[Clang](https://clang.llvm.org/get_started.html),
[CMake](https://cmake.org/download/), and Rust through
[rustup](https://rustup.rs). The repository pins its Rust toolchain in
[rust-toolchain.toml](rust-toolchain.toml). On macOS, install the
[Xcode command-line tools](https://developer.apple.com/xcode/resources/).

```sh
git clone https://github.com/cirocosta/ev.git
cd ev
make install
```

`make install` installs `ev` into `~/.cargo/bin`; set `BINDIR` to change the
destination, and make sure that directory is on your `PATH`. On macOS, it
also installs `~/Applications/ev.app`; set `APPDIR` to change the application
directory. The viewer is ad-hoc signed unless you configure a signing
identity. Use `make install INSTALL_VIEW=` to install only the CLI. See
[Makefile](Makefile) for the targets.

The viewer uses the standalone CLI to connect to the server or start it
on demand. Installation does not restart the server or quit the viewer;
quit and reopen the viewer to use the installed version. Opening a window
reuses a running server with the same application programming interface
(API) version, even when that server is an older build. Read
[The ev server](docs/getting-started.md#the-ev-server) for restart behavior
and [Launch the viewer](docs/ev-view/README.md#launch-the-viewer) for launch
options.

## First session

The default model provider reads the Codex CLI login on the machine running
the server. Install the [Codex CLI](https://github.com/openai/codex#quickstart)
and run `codex login` there. The server reads that login without writing or
refreshing it, as implemented in
[auth.rs](crates/ev-provider/src/auth.rs). Read
[Providers and settings](docs/providers.md) to use another provider or model.

You do not need to start the server yourself: `ev` starts a local one on
demand, and it keeps running after the client exits.

From the directory you want to work in:

```sh
ev --permissions ask "explain this repository"  # interactive session
ev sessions                                    # list sessions
ev resume                                      # reattach to the latest one here
ev view                                        # open the viewer (macOS)
```

**The default permission mode is `full-access`; `--permissions ask` asks
for your approval before commands and file changes, but neither mode is a
sandbox or restricts the server account's access.**

Read [Getting started](docs/getting-started.md) for prompt controls,
approvals, and scripting.

## Documentation

Use [Getting started](docs/getting-started.md) for setup and a guided first
session. [Documentation](docs/README.md) indexes the user guides, viewer
and framework guides, and proposed work.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) before changing the code. The main
checks are:

```sh
make fmt check test
make docs-check
```

## Acknowledgements

The ev-gui framework and `ev-gui-macros` started from Zed's
[gpui](https://github.com/zed-industries/zed) 0.2.2 and remain under the
Apache-2.0 license; see [LICENSE-APACHE](crates/ev-gui/LICENSE-APACHE).
`ev-mermaid` ports diagram layout and rendering from
[Pele](https://github.com/obsidianmd/pele) under the MIT license; see its
[NOTICE](crates/ev-mermaid/NOTICE).
