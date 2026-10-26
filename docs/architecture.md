# Architecture

ev is a Rust workspace whose server owns coding sessions and execution resources.
The terminal and desktop viewer submit commands and follow events. A client can
leave while its session continues. This separation lets the same clients work
with a local daemon or an executing machine reached over the network.

Read [sessions](sessions.md) for the user workflow and [the HTTP API](http-api.md)
for client integration. This page explains the ownership rules contributors must
preserve when changing either side.

## Workspace boundaries

The workspace has 20 crates. Root default builds select the CLI and headless visual
validator; the desktop viewer has its own build target. Shared dependency versions,
Rust edition, and lint policy live in the root `Cargo.toml`.

| Crate | Responsibility |
| --- | --- |
| `ev-protocol` | Shared wire types, provider-neutral messages, authoritative event admission, and presentation folds. |
| `ev-client` | Blocking API client, event following, remote profiles, and HTTP transport. |
| `ev-session` | Session journal, recovery, turn loop, lifecycle, delegation, memory integration, and background work. |
| `ev-provider` | Provider selection, credentials, native model streams, replay, and the Claude Code adapter. |
| `ev-tools` | Native files, search, shell execution, permissions, skills, and tool adapters. |
| `ev-store` | Managed project resources, durable memory versions, background observation results, and notifications. |
| `ev-server` | HTTP routes, listener admission, host assembly, and service shutdown. |
| `ev-cli` | The `ev` executable, daemon commands, terminal interaction, and viewer launch. |
| `ev-remote` | Same-owner Tailscale discovery, SSH workers, session pods driven by kubectl, docker, or ssh, and immutable worker bundles. |
| `ev-mcp` | Execution-host MCP configuration, trust, OAuth, and lazy clients. |
| `ev-browser` | Lazy Chrome startup, session profiles, and CDP control. |
| `ev-computer` | Session-owned desktop references and macOS desktop helpers. |
| `ev-voice` | Dictation, realtime transport, audio codecs, attachment ownership, and native audio helpers. |
| `ev-view` | Desktop application assembly, root view, sessions, cards, and application interactions. |
| `ev-view-document` | Markdown, diagrams, SVG, images, and file previews. |
| `ev-view-editor` | File editor, including syntax highlighting and colors. |
| `ev-view-ui` | Theme, icons, borders, reusable controls, prompt editor, selection, performance instrumentation, and shared benchmark primitives. |
| `ev-mermaid` | Diagram parsing, layout, and rendering. |
| `ev-visuals` | Shared static SVG validation and rendering. |
| `ev-validate` | Headless validation of chat visuals. |

Portable contracts stay below execution and presentation. `ev-protocol` depends on
no other ev crate. `ev-client` may depend on `ev-protocol`, but neither depends on
server or GUI code. [The boundary check](../scripts/check-crates.sh) enforces this
for normal, build, and development dependencies.

The server also uses `ev-client` for outbound operations on remote sessions.
Those calls share transport and wire behavior with user clients. Provider-neutral
messages live in `ev-protocol`; credentials and adapter details stay with the
executing provider. A new reusable component should have an ownership or dependency
boundary that justifies its crate, rather than splitting presentation by file size.

## Viewer dependency direction

The four viewer packages form a one-way dependency graph. Application state stays
in `ev-view`; reusable components do not depend on the application:

```mermaid
flowchart TD
  App[ev-view] --> Document[ev-view-document]
  App --> Editor[ev-view-editor]
  App --> UI[ev-view-ui]
  Document --> Editor
  Document --> UI
  Editor --> UI
```

The prompt editor belongs to `ev-view-ui`; the file editor and its syntax colors
belong to `ev-view-editor`. Document rendering composes these lower-level pieces
without owning session or card policy. Application benchmark cases stay with the
application; shared measurement primitives live in `ev-view-ui`.

These boundaries enable focused builds and tests; they are not a measured speedup
claim. The `dist` profile uses fat LTO and one codegen unit, so cross-crate
optimization can still make a final distribution build expensive.

## A session is its journal

Each session has an append-only JSON journal with one locked writer. The journal
is the durable source of truth for messages, provider replay, tool results,
approvals, questions, workspace binding, and lifecycle transitions. Raw records
retain fields that a particular projection does not interpret.

`AuthoritativeState` in `ev-protocol` admits durable transitions and retains the
state needed to execute them. Its presentation fold exposes the subset used by
clients. The viewer can rebuild its presentation from the stream; a sidebar cache
or rendered transcript does not become another authority.

The session owner holds its state mutex across admission and durable publication:

1. Construct the event with its next sequence and timestamp.
2. Encode it once and check the journal's capacity.
3. Prepare the authoritative transition without mutating retained state.
4. Recheck append admission, write the owned bytes, and sync the journal.
5. Apply the prepared transition, then publish the event and change notification.

The prepared transition and encoded record borrow the same immutable event.
The journal retains its own raw record after persistence. This makes execution
and subscriber updates depend on a successful durable append.

Some records are admitted together in one step, with no effect between them:
a turn's opening records, and the results of one read group. They share one
write and one sync. Each record is admitted against the state that the earlier
records leave. The owner holds its mutex until the sync completes, and only
then publishes each record in order. If a record is refused, the records before
it are still written, and the step fails as it would at that record.

An I/O error can leave an uncertain write. The journal keeps the exact pending
bytes, of one record or of a whole group. The owner fences further execution
and publication, and its state again holds only the durable records. Repair
truncates to the last acknowledged prefix and retries those bytes as one unit
before advancing state. If those bytes opened a turn, its worker never ran, so
the repaired turn runs unless the session is stopping. A successful
acknowledgement and a lost connection therefore have different meanings.
[The HTTP API](http-api.md) explains which client retries have safe
identities.

A synced record survives a crash of ev and of the operating system. On Linux,
the journal syncs with `fsync`. On macOS, it uses a plain `fsync` instead of
`F_FULLFSYNC`, as SQLite does by default: an append takes tens of microseconds
instead of milliseconds. If the Mac loses power, the drive can lose the
writes it acknowledged last. Recovery then treats the journal as ending at an
earlier record.

On restart, replay reconstructs state and recovery accounts for unfinished work.
A torn terminal record can be removed; interior journal corruption is an error.
A crash before a group's sync can keep only part of the group. An operating
system crash can even keep a later page of an unsynced write and lose an
earlier one, whose bytes then read as NULs, which encoding never writes. A
damaged line that holds a NUL is a torn tail when every later line is damaged
the same way or is a record that continues the sequence: a sync makes every
earlier write durable, so such a hole lies only in bytes that nothing
published. A load keeps the records before the first damaged line and removes
the rest, and a reader of an unloaded journal stops at the same record. Any
other damage before the end is an error. Each record of a group was admitted
against the ones before it, so the records kept are a state that single
appends could also leave.
Interrupted turns and undelivered work receive explicit recovery transitions.
Loading a session can perform recovery, so reading history is not a substitute
for copying files behind an active writer.

## From input to a turn

A client claims a session, submits an input identity, and observes acceptance.
Acceptance records the request. A running turn later delivers it into the
conversation. The result arrives through tool and message records followed by a
turn ending; an HTTP acknowledgement does not establish completion.

The native turn loop assembles context from retained conversation and replay,
execution policy, captured project instructions, memory, and requested skills.
It records the provider-facing prompt before dispatch. If that append fails, the
provider request does not start. See [providers](providers.md) for adapters and
[tools](tools.md) for permissions and integrations.

Native providers use ev's tool loop. Claude Code uses its external runtime and
native tools, with ev mediating permissions and retaining resulting evidence.
Their context and tool inventories differ; adapter boundaries preserve those
differences instead of presenting every provider as the same execution engine.

Provider calls, tools, subprocesses, and discovery run outside the session state
mutex. Their results return to the owner for admission. A captured turn identity
prevents a stale result from modifying newer work. Durable observations record
what happened without assuming that cancellation undid an external effect.

A `codemode` program runs on the turn's thread and makes nested calls one at a
time. Each is journaled as its own event kind before approval or execution, so
nested results never enter the conversation. See [code mode](code-mode.md).

Eligible native reads execute in bounded groups, currently at most four. Read
policy also prevents conflicting operations on the same resource from sharing a
group. Writes and other effects form ordering boundaries. Tool results are retained
even when cancellation arrives as a batch finishes. This policy belongs to the
execution layer, not to a provider's request ordering or a UI worker pool.

## Resource ownership and shutdown

The component that starts a resource owns cancellation and cleanup. Sessions own
shell processes, browser profiles, tool contexts, and their subscriptions. Closing
a terminal or viewer only disconnects that client. Archiving and deletion are
explicit session operations with checks for retained work and related resources.

A loaded session that stays idle for 10 minutes is unloaded: it has no turn,
controlling subscriber, queued input, running child or shell, pod, or other pending
work, and no caller holds it. Viewers do not keep it loaded. Its journal closes and
its tools release their resources. The next request loads it again, and recovery
then finds nothing to record. An unloaded session's object appends and publishes
nothing, so only one owner writes a journal.

A viewer of a settled, unloaded session reads its journal under the same per-id
reservation a load holds, after any unsynced tail is synced, and waits for the
session to load, take mail, or go. It then attaches again from its cursor. A
session that is not settled loads on attach, so recovery runs first.

Cancellation is a request to stop work, not proof that a remote write or tool effect
never occurred. Cleanup joins owned workers, closes subscriptions, and reaps owned
processes. Error paths need the same ownership discipline as successful paths;
a failed worker must not prevent cleanup of the remaining resources.

Execution passes cwd and environment explicitly to child processes and requests.
It does not change the server process's cwd, environment, or umask for a session.
Tools use the server account's access. A managed workspace is a separate
working directory, not an operating-system sandbox.

Sessions use existing unmanaged directories or empty managed directories, with
optional explicit organizational project associations. Creation-time Git inputs
name endpoints and branches directly, with no saved repository catalog. A volume
session records its resolved commits before composing its volume, and runs only after
the volume is published; see [volumes](volumes.md). The volume store in
`ev-store` knows handles, copies, and labels, not sessions or Git. A pod
session keeps its journal and model calls here and sends only core tool calls
to a worker in its pod; see [pods](pods.md). Forking
conversation history does not imply an independent filesystem. Subagents have explicit parent ownership;
background companions keep separate tool-free conversations with bounded budgets.
Read [projects](projects.md) and [automation](automation.md) for their workflows.

Optional integrations open resources when used. Browser and MCP clients, native
voice devices, and SSH worker pools do not need to start simply because an idle
client exists. Credential and provider policy checks happen on the executing host.
See [voice](voice.md), [tools](tools.md), and [remote machines](remote.md).

## Transport and derived presentation

Local clients use a private Unix socket. Explicit TCP listeners require a bearer
token; Tailscale admission identifies devices of the same owner. SSH uses verified
forwarding and worker bundles. Network listeners reject browser Origin requests,
and selected operations remain private-socket-only. Transport authentication and
session controller ownership are distinct checks.

Session streams carry durable NDJSON records and transient live frames. Reconnect
uses the last processed durable cursor. Partial text, activity, and current control
restore live presentation without advancing that cursor. A slow subscriber can
reconnect and rebuild from the journal.

`ev-client` is blocking. Terminal and viewer code place those calls on workers
rather than blocking rendering or async executor threads. The desktop sidebar uses
summaries instead of opening every session's full stream. Rendering caches and
optimistic edits remain subordinate to server events and accepted versions.

The viewer's performance work belongs at measured boundaries: decoding,
projection, layout, drawing, and animation. Resource and protocol changes must
preserve those ownership rules. Smaller source files or fewer crates do not by
themselves establish a faster frame or a shorter turn.

## Working on the system

Start with [development](development.md) for build and test commands and
[CONTRIBUTING](../CONTRIBUTING.md) for review requirements. A transport change needs
coverage for cursor and retry semantics; an execution change needs coverage for
admission, cancellation, recovery, and resource cleanup.

Use [configuration](configuration.md) to isolate state and credentials during
experiments. Use [troubleshooting](troubleshooting.md) to distinguish transport
failure, provider failure, and a durable storage problem. The
[viewer guide](viewer.md) covers the desktop client; [installation](install.md)
covers the executable and platform dependencies. [The repository overview](../README.md)
connects these guides to the user workflow.
