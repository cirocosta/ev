# Architecture

ev separates execution from presentation. A Go server owns sessions and runs
tools. The terminal client and Rust viewer send requests and follow events.
Each remote server owns its own sessions, credentials, files, and processes.

## Session state

A session's event log is its durable source of truth. The fold in
[`sdk/go/event`](../sdk/go/event) derives conversation and control state.
Settings changes, tool calls and results, approvals, questions, goals, and
workspace provisioning are recorded as events.

Loading a session replays its log. Recovery records interrupted work rather
than assuming an unfinished call succeeded. Following a session can load it and
append recovery events; reading through the live API is not necessarily a
read-only operation on disk.

The session coordinates its mutable state under its mutex. Network calls,
model execution, and slow filesystem work must not hold that owner. Results
return through the session's event path. A process must not change its working
directory or environment on behalf of one session: those are shared by every
session in the server.

## A turn

The server records accepted input and builds provider context from session
history, instructions, skills, and recalled memory. Native providers run ev's
agent loop and tools. Claude Code runs an external CLI process and its own tools;
ev records its output and mediates approvals.

Tools execute on the session's machine. Permission checks precede actions that
require approval. Independent native reads can overlap; writes and other ordered
actions form boundaries between read groups. Steering lets started calls settle
and records skipped calls before the model continues with new input.

Lisp code mode compiles a small expression to bytecode and runs on the native
loop goroutine. Nested calls are serial and use the same approval/execution path.
Their journal messages carry `parent_call`: the fold retains their tool facts and
outstanding-call recovery evidence without adding their raw results to model
conversation or compaction indexes. See [code mode](code-mode.md).

The log stores replay material that may exceed what a client displays, including
provider-specific reasoning. Treat journals as sensitive data. Provider context
compaction does not erase the recorded conversation.

## Clients and transport

The bundled CLI talks to a private Unix socket and starts a server when needed.
Tailscale connects devices belonging to the same user. Explicit HTTP listeners
use a bearer token. SSH workers use local Unix sockets forwarded by OpenSSH.
See [remote machines](remote.md) for setup and trust boundaries.

The Go CLI is a separate module in `cli/`. It calls the public Go SDK in
`sdk/go/`, which owns the HTTP client, wire types, and shared Go event fold.
Neither module imports the server implementation. The root `cmd/ev` entry point
links the CLI and server into one executable. Root-owned host hooks provide
server startup, local dictation, and terminal-local MCP authentication.

An embedded CLI using `cli.Run` connects to an existing compatible server. It
does not replace that server when build identities differ. Starting or restarting
a server requires `cli.RunWithHost` with a serving hook. The SDK itself never
starts a server.

The [Go SDK guide](../sdk/go/README.md) shows how another client connects and
follows a session. HTTP handlers live in `internal/server`; public Go request,
response, and event types live in the SDK. Network handlers currently reject
browser Origin headers.

The viewer folds events into a transcript in `ev-protocol`. The sidebar reads
session summaries instead of following every journal. Blocking requests and
streams run outside the UI loop and report results back to it.

Closing a client does not close a session. Archiving is an explicit server action
and may also release a managed workspace. Forking conversation history does not
provide independent files; workspace isolation is a separate operation.

## Projects and background work

Configured projects materialize private Git repositories on the executing
server. Provisioning intent, selected commit, readiness, and ownership are
recorded with the session. The current project catalog cannot redefine an
existing workspace's identity.

Subagents are child sessions. The parent records their handles and receives
results at safe turn boundaries. Background companions have separate tool-free
conversations; accepted summaries and milestones are recorded on the root.
User workflows start ordinary sessions with approval-required permissions.

Memory has session, project, and machine scopes. Broader facts and routine
results have dedicated stores; they are not snapshots used to reconstruct
session state.

## Code map

| Path | Responsibility |
| --- | --- |
| `cmd/ev`, `internal/host` | Single executable assembly and server construction |
| `cli`, `cli/internal/term` | Go CLI and terminal presentation |
| `sdk/go`, `sdk/go/api` | Public HTTP client and wire types |
| `sdk/go/event`, `sdk/go/message`, `sdk/go/skill` | Shared Go fold, events, and portable metadata |
| `internal/server`, `internal/session` | HTTP handlers and session lifecycle |
| `internal/client`, `internal/event` | Internal compatibility aliases for the public SDK |
| `internal/agent`, `internal/llm`, `internal/claude` | Turns and provider execution |
| `internal/tool`, `internal/shell` | Agent tools and background processes |
| `internal/project` | Repository acquisition and workspace ownership |
| `internal/providerconfig` | Connections, credentials, role defaults |
| `internal/tailnet`, `internal/workerbundle` | Discovery, SSH transport and setup |
| `internal/memory`, `internal/routine` | Facts, companions, audits, workflows |
| `internal/mcp`, `internal/skill` | External tools and skill discovery |
| `internal/browser`, `internal/computer` | Browser and desktop control |
| `internal/voice`, `internal/dictate` | Spoken interaction and transcription |
| `internal/visual` | Backend visual validation and repair |
| `view/crates/ev-protocol` | Rust events, fold, transcript model |
| `view/crates/ev-client` | Rust server client |
| `view/crates/ev-view` | GPUI desktop app |
| `view/crates/ev-mermaid` | Mermaid parser, layout, and CLI |
| `view/crates/ev-visuals`, `view/crates/ev-validate` | SVG safety and headless validation |

See [CONTRIBUTING.md](../CONTRIBUTING.md) for checks and integration testing.
