# ev

ev is a coding agent with a terminal client and a native desktop viewer.
Sessions run on a server on your machine or another machine you connect to.
You can detach, reconnect, and follow the same work from either client.

The server records conversations, tool calls, approvals, and changes in session
logs. Closing a client leaves the session on the server. Tools run on the
session's machine, in its working directory.

## Start

Build from source on macOS or Linux. Install Go 1.27.1 or newer, Git, and Make.
Rust is optional for the terminal client; it builds the desktop viewer and
diagram validator. See [installation](docs/install.md) for platform prerequisites.

```sh
git clone https://github.com/cirocosta/ev.git
cd ev
make install
```

Put Go's install directory on `PATH`: `go env GOBIN`, or `$(go env GOPATH)/bin`
when `GOBIN` is empty. On macOS, `make install` also installs the viewer when
Cargo is available. On Linux, install it separately with `make view-install`.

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

| Task | Guide |
| --- | --- |
| Install the CLI, viewer, or helpers | [Install](docs/install.md) |
| Start, steer, resume, and close work | [Sessions](docs/sessions.md) |
| Review conversations and edit files | [Viewer](docs/viewer.md) |
| Choose models and configure credentials | [Providers](docs/providers.md) |
| Create isolated Git workspaces | [Projects](docs/projects.md) |
| Connect through Tailscale, SSH, or HTTP | [Remote machines](docs/remote.md) |
| Integrate with the server | [HTTP API](docs/http-api.md) |
| Plan work and run toward an objective | [Planning and goals](docs/planning-and-goals.md) |
| Delegate work or schedule sessions | [Subagents and routines](docs/subagents-and-routines.md) |
| Reuse facts across sessions | [Memory](docs/memory.md) |
| Add instructions, skills, and external tools | [Skills and MCP](docs/skills-and-mcp.md) |
| Compose tools and filter results in Lisp | [Code mode](docs/code-mode.md) |
| Use a browser or control a Mac desktop | [Browser and computer](docs/browser-and-computer.md) |
| Dictate or talk to a session | [Voice](docs/voice.md) |
| Render and validate visual output | [Diagrams](docs/diagrams.md) |
| Locate settings and stored data | [Configuration](docs/configuration.md) |
| Diagnose setup and runtime failures | [Troubleshooting](docs/troubleshooting.md) |
| Integrate another client | [Go SDK](sdk/go/README.md) |
| Understand the implementation | [Architecture](docs/architecture.md) |

For build checks, integration testing, and development practices, read
[CONTRIBUTING.md](CONTRIBUTING.md).
