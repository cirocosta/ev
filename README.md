<p align="center">
  <img src="packaging/macos/ev.svg" width="128" height="128"
    alt="ev app icon: paper layered into amber and ink by a wave">
</p>

# ev

ev is a coding agent: it uses a large language model to read and change
code and to run commands for you. Its sessions live on a server, so the
work continues after you close the terminal, the desktop app, or the iOS
app that started it, and you can pick it up again from any of them.

```mermaid
flowchart TB
    subgraph Clients
        T["Terminal: ev"]
        D["Desktop viewer"]
        I["iOS app"]
    end
    subgraph Server["ev server"]
        S["Sessions"]
        J["Session journals"]
        V["Session volumes"]
    end
    subgraph Tools["Where tools run"]
        A["Server account"]
        P["Pods: Docker, Kubernetes, SSH"]
    end
    M["Model providers"]
    R["Other ev servers"]
    Clients <-->|"requests, events"| S
    I -->|"voice audio"| S
    Clients <-->|"requests, events"| R
    S -->|"appends"| J
    S -->|"working copies"| V
    S -->|"tool calls"| Tools
    S -->|"model calls, voice audio"| M
    S -->|"child sessions"| R
```

A session is one unit of agent work. The ev server owns it and records
every message, tool call, and approval in the session's journal, an
append-only file. Clients only show those events and send requests, which
is why closing a client does not stop the work. The server makes the
session's model calls, including the audio of a voice conversation, and
runs the tools in its own account or in a pod. A client can also reach
the ev servers on your [other machines](docs/remote.md) or in a
[microVM](docs/microvms.md), and a session can start child sessions
there.

## What you get

- [Sessions](docs/sessions.md) that outlive their clients: start in the
  terminal, detach, and resume later from the terminal or the viewer.
- A native macOS [viewer](docs/ev-view/README.md) with tabs and columns
  for several sessions side by side, drawn with ev's own UI framework.
- [Tools](docs/tools.md) for the model: files, shell, a browser,
  [desktop control](docs/computer.md), and external tools through the
  Model Context Protocol ([MCP](docs/mcp.md)).
- [Subagents](docs/subagents.md): a session can delegate bounded work to
  child sessions.
- Work on [other machines](docs/remote.md), in Docker containers, or in
  Kubernetes pods, with the session still owned by a server you run.
- Git [inputs](docs/sessions.md#inputs) that give each session its own
  checkout.
- [Memory](docs/memory.md): short facts that later sessions start with.

| Component | Platforms |
| --- | --- |
| `ev` command-line interface (CLI) and server | macOS, Linux |
| Desktop viewer | macOS, experimental Linux X11 preview |
| [iOS app](apps/ios/README.md) | iOS 26 or later, experimental |

## Build and install

You need [Git](https://git-scm.com/downloads),
[Make](https://www.gnu.org/software/make/), a C and C++ compiler,
[CMake](https://cmake.org/download/), and Rust through
[rustup](https://rustup.rs). The repository pins its Rust toolchain in
[rust-toolchain.toml](rust-toolchain.toml), and rustup installs it on the
first build. On macOS, also install the
[Xcode command-line tools](https://developer.apple.com/xcode/resources/).

Git must also have read access to the private
[ev-ui toolkit](https://github.com/cirocosta/ev-ui). Cargo fetches the
pinned revision using your Git credentials. No sibling checkout is needed.

```sh
git clone https://github.com/cirocosta/ev.git
cd ev
make install
```

`make install` builds a release `ev` and installs it into `~/.cargo/bin`.
Set `BINDIR` to install somewhere else, and make sure that directory is on
your `PATH`. On macOS it also builds the viewer and installs it as
`~/Applications/ev.app`; set `APPDIR` to change that directory, or run
`make install INSTALL_VIEW=` to install only the CLI. On Linux it installs
only the CLI. `ev version` prints the installed build.

On a Linux X11 desktop with OpenGL 4.3 and the EGL, SDL2 and X11
libraries, run these commands to install the optional viewer and try the demo.

```sh
cargo install --locked --path crates/ev-desk --features linux-preview --bin ev-view
ev view --linux-preview --demo
```

Keep `ev-view` beside `ev` or on your `PATH`. The demo uses synthetic
data and needs no server. To open an existing local server, replace
`--demo` with `--socket /absolute/path/to/ev.sock`. The preview runs
in the foreground. See the [Linux preview notes](perf/linux-desk/README.md)
for the supported input and rendering paths and their known limits.

## First session

ev needs access to a model. The default provider reuses the login of the
[Codex CLI](https://github.com/openai/codex#quickstart): install it and
run `codex login` on the machine that runs the ev server. ev reads that
login and does not change it.

You do not start the server yourself. The first `ev` command starts a
local one, and it keeps running after the command exits.

From the directory you want to work in:

```sh
ev --permissions ask "explain this repository"  # start an interactive session
ev sessions                                     # list sessions
ev resume                                       # reattach to the latest one here
ev resume --observe                             # watch it without taking control
ev view                                         # open the viewer (macOS)
```

Inside the terminal session, type `/edits` to see which files have recorded
edits. Use `/edits --all` for the full list.

**Sessions start in the `full-access` permission mode unless you pass
`--permissions ask`, which makes ev ask before it runs commands or
changes files, or `--permissions read-only`, which makes ev refuse them.
These modes control approval, not isolation. Without a pod, tools run
with the server account's access.** See [Pods](docs/remote.md#pods) to run
tools in a separate environment.

## Documentation

[Getting started](docs/getting-started.md) walks through a first terminal
session. [Pair an iPhone](apps/ios/README.md#connect-to-a-server) to
continue from iOS, or use the [documentation index](docs/README.md) to
find the desktop guides, HTTP API, and contributor references.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) before you change the code, and
[Architecture](docs/architecture.md) for a map of it. The main checks
are:

```sh
make fmt check test
make docs-check
```

## Acknowledgements

`ev-mermaid` ports diagram layout and rendering from
[Pele](https://github.com/obsidianmd/pele) under the MIT license; see its
[NOTICE](crates/ev-mermaid/NOTICE).
