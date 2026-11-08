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
- Skills, MCP servers, browser and desktop tools, subagents, voice input, and
  computer-wide dictation into any app.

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
recorded tool facts. Nested code-mode results use the same rows, indented under a
`λ program` row, and the status line names the open nested call. The closing
program row counts its calls and gives a failure's reason, never the source.
Successful tool payloads stay in session history. Pass `ev --compact=false` or
`ev resume --compact=false` for expanded tool previews and memory notes;
`ev view dump --full --live ID` shows the full visible history. Approval and
question prompts remain interactive.

Conversation blocks share a content margin and one blank line between them;
tool and context rows stay grouped. Submissions have a neutral background when
color is enabled. Compact memory notices show recall counts instead of note
bodies, and plan mode and skill context show one line instead of their text.
Committed output stays in scrollback; only the active bottom rows update.

At the `>` prompt, `/model`, `/provider`, and `/effort` show current values. Add
arguments to change them. A `/` line that is no command stays in the draft.
`/help` lists commands and editing keys. A pending approval or question takes
the line first: `approve [y/N]>` takes y or n, and `answer [blank skips]>` runs
`/quit` and what only reads, such as `/help`, and refuses any other line opening
with a command. `/fork` leaves for a new session at either prompt; the request
stays pending in the source, and `ev resume` returns to it. A leading space
sends a line as text, and a path is an answer.

One client controls a session at a time. `ev resume` takes control, and a
terminal that loses it shows `observing` in its status line. Whatever is
pending, an observer can read settings and `/help`, list sessions with
`/resume`, read `/voice status`, and `/quit` without taking control, and `/new`,
`/resume ID`, or `/fork` claims only the session it goes to. Enter on any other
draft takes control back and keeps the draft, so a second Enter sends it. Enter
on an empty draft leaves control where it is.

For scripts, `ev ask "PROMPT"` prints a session's answer and names the session
on stderr, and `ev decide "QUESTION"` prints a yes or no verdict from Jev as
JSON and exits 0 only for yes, for gates such as CI checks; see
[decisions in scripts](docs/decide.md). No one attends these: they leave each
question blank and, with `--permissions ask`, refuse each approval, and say so on
stderr.

`ev ask --id ID "PROMPT"` continues an idle session. `ID` may be a unique prefix,
or `last` for the newest session in this directory (with `--remote`, the newest
on that server). It takes control from any client that holds the session, and
`--provider`, `--model`, and `--effort` stay with the session for later turns.
A session with a running turn, queued input, or a pending approval or question
is refused with its status and exit 1; `ev resume ID` attends to it.

SIGINT or SIGTERM to `ev ask` interrupts its turn, then kills `ev` with that
signal, so a script around it stops too; one that `ev` starts with ignored stays
ignored, as in a shell's background job. A hangup ends only the client, so the
turn outlives a logout, and `nohup` works as usual. A lost local server
ends it after 30 seconds with how to resume, and `ev resume ID` starts the server
again. With `--remote`, `ev ask` retries until the server answers: a network cut
says nothing of the turn behind it.

Run `ev --help` for a summary of commands and flags.

## Documentation

Start at the [documentation index](docs/README.md).

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) before changing the code. The main
checks are:

```sh
make fmt check test
make docs-check
```

## Acknowledgements

`ev-gui` and `ev-gui-macros` started from Zed's
[gpui](https://github.com/zed-industries/zed) 0.2.2 and remain under the
Apache-2.0 license; see [LICENSE-APACHE](crates/ev-gui/LICENSE-APACHE).
`ev-mermaid` ports layout and rendering from Pele under the MIT license; see
its [NOTICE](crates/ev-mermaid/NOTICE).
