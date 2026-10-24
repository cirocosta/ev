# Architecture

ev is a Rust workspace with one executable, a server, a terminal client, and a
GPUI desktop viewer. The server owns session execution. Clients submit commands
and follow events. Each executing machine owns its credentials, files, and processes.

## Crate boundaries

| Crate | Responsibility |
| --- | --- |
| `ev-protocol` | Wire types, provider-neutral messages, strict durable fold, viewer projection |
| `ev-client` | Shared blocking client, replay streams, remote profiles and pooled transport |
| `ev-session` | Journal, recovery, lifecycle, agent loop, delegation and background work |
| `ev-provider` | Native model streams, replay, credentials, configuration and Claude adapter |
| `ev-tools` | Native files/search/shell tools, skills, permissions and integration adapters |
| `ev-store` | Managed repositories, memory versions, routines and notifications |
| `ev-server` | HTTP API, transport admission, listeners and host assembly |
| `ev-cli` | The `ev` executable, daemon lifecycle, commands and terminal UI |
| `ev-remote` | SSH workers, immutable bundles and same-owner Tailscale discovery |
| `ev-mcp` | MCP configuration, trust, OAuth and lazy clients |
| `ev-browser` | Session-owned Chrome profile and CDP control |
| `ev-computer` | Desktop control through macOS helpers |
| `ev-voice` | Dictation, realtime transport, audio codecs and native audio helpers |
| `ev-view` | Desktop presentation and interaction |
| `ev-mermaid` | Diagram parsing, layout and rendering |
| `ev-visuals` | Shared static SVG validation and rendering |
| `ev-validate` | Headless visual validation executable |

The workspace centralizes shared dependencies and lint rules. Protocol and client
crates do not depend on the backend or GUI. Provider configuration types are shared
by server and client. The backend uses the client for outbound remote-session
operations instead of maintaining another HTTP implementation.

## Durable state and recovery

A session's append-only journal is its durable source of truth. The authoritative
fold retains provider replay, messages, workspaces, approvals, goals, and control
state. The viewer projection keeps the subset needed for presentation. Raw journal
records retain fields that a projection does not interpret.

The journal has one locked writer. Admission validates a transition before writing;
successful persistence precedes state publication. Recovery repairs interrupted
tails and records unfinished work. A failed or uncertain write cannot be treated
as completed execution. Reading a live session can trigger recovery.

Session state has an explicit owner. Provider calls, tools, remote operations, and
background services return results to that owner. Execution does not change process
cwd or environment. Closing a client does not terminate a session. Archiving and
history deletion are explicit operations with resource-ownership checks.

## A turn

The server records input and assembles context from the journal, execution policy,
captured project instructions, skills, and memory. Native providers use ev's tool
loop. Claude Code uses its external runtime and tools with approval mediation.

Independent native reads have bounded concurrency. Writes and other effects form
ordering boundaries. Tool observations and provider replay are retained so later
turns do not infer that an unfinished external operation succeeded. A captured turn
identity prevents stale asynchronous results from mutating newer work.

Managed projects record immutable workspace intent and a selected commit before
materialization. Retries use the recorded binding. Forked conversation history does
not imply independent files. Subagents are sessions with explicit parent ownership.
Background companions have tool-free contexts and bounded budgets.

## Transport and presentation

Local clients use a private Unix socket. Explicit TCP listeners use bearer tokens;
Tailscale listeners admit devices belonging to the same owner. SSH uses verified
local forwarding and immutable worker bundles. Browser Origin headers are rejected.
See [remote machines](remote.md) and the [HTTP API](http-api.md).

Event streams use NDJSON and sequence cursors. Transient live frames do not replace
durable records. Clients distinguish accepted requests from finished work and retry
only mutations with safe identities. Blocking client work runs outside UI loops.

The viewer reads summaries for the sidebar instead of following every journal.
Its caches remain subordinate to events. The crate split follows reusable behavior
and dependency boundaries; GPUI presentation remains together in `ev-view`.

## Rust migration

The unreleased Go implementation has been removed. This is a clean slate Rust
implementation; historical byte-for-byte compatibility is not a release contract.
Language-neutral fixtures retain useful behavioral evidence. See
[the migration record](rust-migration.md) for capability coverage, validation,
and platform limits.
