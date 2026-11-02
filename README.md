<p align="center">
  <img src="packaging/macos/ev.svg" width="128" height="128" alt="ev app icon: paper layered into amber and ink by a wave">
</p>

# ev

ev is a coding agent whose sessions live on a server. You talk to a session
from the terminal or from `ev-view`, a native macOS desktop viewer, and the
work keeps running when you close either one.

The server keeps an append-only journal per session: messages, tool calls,
approvals, and file changes. Clients follow that journal and submit requests.
Tools run on the session's machine, in its working directory, with the server
account's access.

## Features

- Detachable sessions: start in the terminal, reconnect later, follow the same
  session from the viewer.
- A native desktop viewer built on `ev-gui`, ev's own GPU-rendered UI framework,
  designed for long sessions and *many* long horizon sessions at once.
- Configured projects that give each task its own Git workspace.
- Remote machines and pods for running sessions somewhere else.
- Skills, MCP servers, browser and desktop tools, subagents, and voice
  dictation.

## Platforms

| Component | Platforms |
| --- | --- |
| `ev` (CLI and server) | macOS, Linux |
| `ev-view` (desktop viewer) | macOS |

## Build and install

You need Git, Make, a C/C++ compiler, CMake, and Rust through
[rustup](https://rustup.rs), which picks up the toolchain pinned in
[`rust-toolchain.toml`](rust-toolchain.toml). On macOS, install the Xcode
command-line tools.

```sh
git clone https://github.com/cirocosta/ev.git
cd ev
make install
```

`make install` builds `ev` into `~/.cargo/bin` (set `BINDIR` to change it). On
macOS it also installs an ad-hoc signed `~/Applications/ev.app` (set `APPDIR`
to change the application directory). Open **ev** from Spotlight, or use `ev view`.
The `ev-view` launcher beside `ev` opens that exact app. `make install INSTALL_VIEW=`
installs only the CLI. Local installs use the existing release build cache; they
do not build release archives or require notarization.

The app uses the standalone CLI to connect to the daemon or start it on demand.
Opening a window does not upgrade a running daemon, and quitting the app leaves
sessions running. Use `ev restart` explicitly when needed. Installation never
restarts the daemon or quits the viewer; quit and reopen to use an updated app.
App staging/signing failures preserve the previous app and launcher, but the CLI
may already have updated: installation is not a transaction across all artifacts.

## First session

The default provider reads the Codex CLI login. On the machine that runs ev,
install the Codex CLI and run `codex login`. ev reads that login; it does not
write it.

From the directory you want to work in:

```sh
ev --permissions ask "explain this repository"   # interactive session
ev sessions                                      # list sessions
ev resume                                        # reattach to the latest one here
ev view                                          # open the desktop viewer
```

**The default permission mode is `full-access`.** Pass `--permissions ask` to
approve commands and file changes before they run. Approval is not a sandbox:
tools always run with the server account's access, and a project workspace is
not a security boundary.

Interactive sessions show compact tool rows by default: a short verb, recorded
execution time when available, and a bounded hint. File changes, search counts,
test totals, plan progress, shell process IDs, and exceptional outcomes come from
recorded tool facts. Nested code-mode results use the same rows with indentation.
Successful tool payloads stay in session history. Pass `ev --compact=false` or
`ev resume --compact=false` for expanded tool previews and memory notes;
`ev view dump --live ID` shows the full history. Approval and question prompts
remain interactive.

Conversation blocks share a content margin and one blank line between them;
tool and context rows stay grouped. Submissions have a neutral background when
color is enabled. Compact memory notices show recall counts instead of note
bodies. Committed output stays in scrollback; only the active bottom rows update.

At the prompt, `/model`, `/provider`, and `/effort` show current values. Add
arguments to change them. `/help` lists commands and editing keys. When no
approval or question is pending, you can also read settings and help while
observing another client.

For scripts, `ev ask "PROMPT"` prints a session's answer, and `ev decide
"QUESTION"` prints a yes or no verdict from Jev as JSON and exits 0 only for
yes, for gates such as CI checks; see [decisions in scripts](docs/decide.md).

Run `ev --help` for a summary of commands and flags.

## Documentation

Start at the [documentation index](docs/README.md). It currently covers the
desktop side in depth:

- [Computer control](docs/computer.md): accessibility-first desktop tools and
  explicit physical fallback on macOS and Linux.
- [ev-view](docs/ev-view/README.md): the viewer, its architecture, and its
  features.
- [ev-gui](docs/ev-gui/README.md): how the UI framework works, from entities
  and elements down to the Metal renderer.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) before changing the code. The main
checks are:

```sh
make fmt check test
make docs-check
```

## Acknowledgements

`ev-gui` and the `ev-gui-*` crates started from Zed's
[gpui](https://github.com/zed-industries/zed) 0.2.2 and remain under the
Apache-2.0 license; see [LICENSE-APACHE](crates/ev-gui/LICENSE-APACHE).
`ev-mermaid` ports layout and rendering from Pele under the MIT license; see
its [NOTICE](crates/ev-mermaid/NOTICE).
