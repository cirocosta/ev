# ev

ev is a coding agent with a terminal client and a native desktop viewer.
Sessions run on a server on your machine or another machine you connect to.
You can detach, reconnect, and follow the same work from either client.

The server records conversations, tool calls, approvals, and changes in session
logs. Closing a client leaves the session on the server. Tools run on the
session's machine, in its working directory.

## Start

Build from source on macOS or Linux with Rust, Git, Make, a C compiler, and CMake.
The root Rust toolchain file selects the compiler. See
[installation](docs/install.md) for platform prerequisites.

```sh
git clone https://github.com/cirocosta/ev.git
cd ev
make install
```

Put `~/.cargo/bin` on `PATH`, or set `BINDIR` when installing. `make install`
installs `ev` and `ev-view` for the local machine. It does not require Docker.

The default provider uses Codex authentication. Install and authenticate the
[Codex CLI](https://learn.chatgpt.com/docs/codex/cli) on the machine running ev with `codex login`. ev reads that login;
it does not write the Codex CLI's authentication file. Other provider options
are in [providers](docs/providers.md).

From the directory where you want to work:

```sh
ev --permissions ask "explain this repository"
ev ask --permissions ask "summarize the current changes"
ev view
```

The first command opens an interactive session. The second prints an answer
to standard output and denies tool actions that require approval. The third opens the desktop viewer, if installed.

**The default permission mode is `full-access`.** Use `--permissions ask`
to require approval for commands and file changes. Approval is not an OS
sandbox: tools run with the server account's access. A configured project
provides a separate Git workspace, not a security boundary.

## Continue working

```sh
ev sessions
ev resume
ev resume SESSION_ID
```

Replace `SESSION_ID` with a session ID or unique prefix. Bare `ev resume`
selects the latest open root session in the current directory. In the terminal,
Ctrl-D on an empty draft detaches; the session can continue running.

Use [configured projects](docs/projects.md) for a fresh workspace per task,
and [remote machines](docs/remote.md) to run work elsewhere.

## Documentation

Use the [documentation index](docs/README.md) to find a task guide.

- [Sessions](docs/sessions.md) and [Viewer](docs/viewer.md): run and review work.
- [Configuration](docs/configuration.md) and [Providers](docs/providers.md):
  choose settings and credentials on the executing machine.
- [Projects](docs/projects.md), [Remote machines](docs/remote.md), and
  [Automation](docs/automation.md): isolate, distribute, and schedule work.
- [HTTP API](docs/http-api.md): integrate another client.
- [Architecture](docs/architecture.md) and [Development](docs/development.md):
  understand ownership, run checks, and measure changes.

Read [CONTRIBUTING.md](CONTRIBUTING.md) before changing the implementation.
