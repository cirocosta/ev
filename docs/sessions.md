# Sessions

A session is one unit of agent work owned by the ev server and recorded in
an append-only, durable journal. It survives closing the terminal or the
desktop viewer ([Viewer overview](ev-view/README.md)), so you can return to
the same work. Read [Getting started](getting-started.md) first for setup.

## Mental model

A client is anything that calls the server: the `ev` command, desktop
viewer, or another ev server. One client controls a session at a time;
others observe it. A turn runs from the input the model receives to its
final reply.

Tools are capabilities the session offers the model. Shell and file tools
use its working directory: an existing directory chosen with `--cwd`, or a
session volume, a server-owned directory holding its files. The server
records durable events in the journal.

An input is a named source the server copies into the working directory;
see [Inputs](#inputs). A pod is where a session's core tools (its shell and
file tools) run; see [Tool availability](tools.md#tool-availability). It can
be a Kubernetes pod, a Docker container, or a directory on a machine reached
over Secure Shell (SSH); see [Pods](remote.md#pods).

```mermaid
flowchart LR
    C["Clients: ev and viewer"] -->|"one controls, others observe"| S[Session]
    V["ev server"] -->|owns| S
    S -->|"durable events"| J[Journal]
    S -->|"tool calls"| T["Shell and file tools"]
    T -->|"use on the server or in a pod"| W["Working directory: existing or volume"]
```

Every session has one status. `ev sessions` shows it, and `--status` filters
its output by these values:

| Status | Meaning |
| --- | --- |
| `provisioning` | The session's files or pod are not ready, including after preparation fails; see [Inputs](#inputs) to retry. |
| `idle` | No model turn, approval, or question is pending. |
| `running` | A model turn is active. |
| `approval` | A tool call is waiting for a person's approval. |
| `question` | The session is waiting for an answer to a question. |
| `closed` | The session is archived and cannot accept new work. |

Archiving ends a session; [Archive and delete](#archive-and-delete) lists
refusals. Deletion removes it rather than giving it another status.

```mermaid
stateDiagram-v2
    state "Unarchived session" as Open {
        state "`provisioning`" as Provisioning
        state "`idle`" as Idle
        state "`running`" as Running
        state "`approval`" as Approval
        state "`question`" as Question
        [*] --> Provisioning: create with inputs or a pod
        [*] --> Idle: create in an existing directory
        Provisioning --> Idle: preparation succeeds
        Idle --> Running: turn starts
        Running --> Approval: request approval
        Approval --> Running: approval resolved
        Running --> Question: ask a question
        Question --> Running: answer received
        Running --> Idle: turn ends
    }
    state "`closed`" as Closed
    Open --> Closed: archive
    Closed --> [*]: delete journal and session volume
```

Statuses: [lib.rs](../crates/ev-session/src/lib.rs). Journals:
[journal.rs](../crates/ev-session/src/journal.rs).

A project labels sessions; it has a name and optional description but no
repository or directory. See [Workspace](ev-view/workspace.md).

## Start a session

Run `ev` for an interactive session. When the prompt line is empty, Ctrl-D
detaches: the terminal client exits without stopping the server's session.
Reconnect with `ev resume` and its session ID; see
[Find and resume sessions](#find-and-resume-sessions). To start with a prompt:

```sh
ev 'Explain how this repository runs its tests'
```

Without inputs or a pod, a local session uses your current directory unless
you set `--cwd`. For a session on another server (selected with `--remote`),
`--cwd` must be an absolute path on that server; omitting it uses the
server's default directory.

| Flag | Purpose |
| --- | --- |
| `--cwd DIR` | Use an existing working directory. |
| `--provider NAME` | Select a connection, a configured model-provider entry; see [Connections and roles](providers.md#connections-and-roles). |
| `--model ID` | Select the model for that connection. |
| `--effort LEVEL` | Set the model's reasoning effort. |
| `--permissions full-access\|ask` | Choose the permission mode (default: `full-access`), which governs approvals, not isolation; see [Permissions and approvals](getting-started.md#permissions-and-approvals). |
| `--remote NAME` | Connect to a remote (a saved server profile) or a machine (a reachable host running a server); see [Remote servers](remote.md#remote-servers). |
| `--pod POOL` or `--on POOL` | Run core tools in a compute pool, a named `compute` entry in `settings.json`; see [Compute pools](remote.md#compute-pools). |
| `--on KEY=VALUE[,KEY=VALUE]` | Choose a compute pool whose labels match every `KEY=VALUE` pair. |
| `--image IMAGE` | Override the image for a pod session. |

`--pod` and `--on` exclude each other; `--image` requires one of them.
Without explicit inputs, a pod session copies your current directory into
an input named `checkout` and uploads it when the server is remote. Before
you start one, make sure that directory holds nothing you do not want
copied. [Pods](remote.md#pods) covers setup and image selection.

Use `--` to end flag parsing: `ev -- --explain-this-option` treats the
last word as prompt text.

For noninteractive work, use `ev ask`; see
[Scripting with ev ask](getting-started.md#scripting-with-ev-ask).

Flag validation: [args.rs](../crates/ev-cli/src/args.rs).

## Inputs

Repeat `--input` to copy sources into separate named subdirectories of a
new session volume, without changing the sources in place.

| Form | Source |
| --- | --- |
| `--input NAME=git:ENDPOINT#BRANCH[#COMMIT]` | A Git repository and branch, optionally pinned to a commit. |
| `--input NAME=volume:HANDLE[/PATH]` | An existing volume, optionally restricted to a subdirectory. |
| `--input NAME=dir:PATH` | A directory visible to the server. |

Use unique names of 1 to 64 ASCII letters, digits, dots, underscores, or
dashes, starting with a letter or digit. New inputs cannot be named `.`;
both `--input` and pod sessions reject `--cwd`.

A Git input gives the session a managed workspace: a checkout that ev
provisions in the named subdirectory of the session volume, on a new branch
named `ev/task/SESSION_ID`. Archiving keeps the checkout, including
uncommitted work, because it lives in the volume. A managed workspace is
not a security boundary. The input's source branch is required; an optional
commit is a full 40-character lowercase hexadecimal ID.

This example combines the ev repository with an existing `./fixtures` directory:

```sh
ev --input app=git:https://github.com/cirocosta/ev.git#main \
   --input fixtures=dir:./fixtures \
   'Compare the fixtures with the parser in app'
```

The following layout adds a third input, `data`, copied from a volume.
Tools start in the outer working directory, not inside `app`.

```mermaid
flowchart LR
    G["git:ENDPOINT#BRANCH"] -->|provision and copy| A[app]
    V["volume:HANDLE/PATH"] -->|copy| B[data]
    D["dir:PATH"] -->|copy without Git-ignored paths| C[fixtures]
    subgraph W["Session working directory"]
        A
        B
        C
    end
```

A `dir:` input copies the directory, skipping Git-ignored paths when Git
can identify them; outside a checkout, or if Git fails, it skips nothing.
Local relative paths resolve from where you run the command-line interface
(CLI); remote `dir:` inputs require an absolute server path.

The server accepts `dir:` inputs, and `git:` inputs with an absolute path
or `file://` endpoint, only over its own Unix socket. Network listeners,
including Tailscale (a private network linking your devices), refuse them.
Use a network Git URL or `volume:` when connecting over the network; see
[Reach the server](http-api.md#reach-the-server).

A volume input requires a settled source: archive the session that owns or works
in the source volume before copying it. See [Volumes](volumes.md) for copy
behavior. Preparation prints a session ID; if it fails, repeat the same request
with `--id ID`, the session's full ID (a prefix or `last` is refused), to finish
preparation without resetting a ready volume or following a newer Git commit.

Input syntax: [event.rs](../crates/ev-protocol/src/event.rs). Composition:
[ev-session/volumes.rs](../crates/ev-session/src/volumes.rs).

## Find and resume sessions

`ev sessions` lists sessions on servers it finds locally, on Tailscale, and
on configured SSH machines. [Machines](remote.md#machines) explains discovery.
Add flags to restrict the listing:

```sh
ev sessions
ev sessions --status idle,running --top-level
ev sessions --remote build-machine --status closed
```

Listings include the ID, machine, parent, status, update time, directory,
and title. `--top-level` excludes child sessions created through
[Subagents](subagents.md). `--status` accepts the six statuses in
[Mental model](#mental-model), separated by commas. `--remote NAME` selects
one server; otherwise unreachable remote servers cause warnings, not failure.

Run `ev resume` or `ev resume last` to reconnect and take control of the
most recently updated unarchived top-level session in your current
directory. Use `ev resume ID` for a specific session; replace `ID` with its
full ID or a unique prefix. `--cwd DIR` changes the directory used to select
`last`, not the resumed session's working directory.

A local session started with `--input`, `--pod`, or `--on` works in its
volume, so `last` cannot find it from your project directory. Use its ID or
prefix from `ev sessions` with `ev resume` or `ev close`, or select its
volume path with `--cwd`. On remote servers, `last` is not directory-filtered
unless you supply `--cwd`.

An explicit ID or prefix first searches the selected server. Without
`--remote`, a miss also searches discovered machines; ambiguous matches
fail. `last` never searches other machines. Resuming does not reopen an
archived session or change its permission mode. To open a session in the
viewer, see [Launch the viewer](ev-view/README.md#launch-the-viewer).

Selection rules live in [selection.rs](../crates/ev-cli/src/selection.rs)
and [app.rs](../crates/ev-cli/src/app.rs).

## Archive and delete

Archiving stops session work and changes its status to `closed`. It keeps
the journal and session volume. Replace `ID` with a full ID, unique prefix,
or `last`:

```sh
ev close ID
ev close --discard-workspace ID
```

Archive leaves an existing `--cwd` directory in place and keeps a session
volume and every file in it, including uncommitted work in a Git input's
checkout. For a pod, archive copies files back to its volume before
completing. `--discard-workspace` skips the copy without changing the files
already in the volume. Pods reject `--keep-workspace` because they keep
that volume. Neither flag changes files in non-pod sessions created with `ev`.

If copying fails after the status becomes `closed`, run `ev close ID` to
retry. Use `ev close --discard-workspace ID` only to discard the pod's
changes instead; copy out any pod files you need first.

Archive and delete refuse while child sessions still have delegated work
running, or the server cannot verify that the work has settled; see
[Subagents](subagents.md). Delete also refuses while child sessions remain
or another session's working directory lies inside this session's volume.
Delete those dependent sessions first. For the viewer's `/archive`, see
[Slash commands](ev-view/commands.md#slash-commands).

Deletion permanently removes an archived session's journal, attachments,
and session-owned volume. It does not delete an ordinary `--cwd` directory.
Use a full ID or unique prefix, never `last`. The CLI asks for confirmation
in a terminal; `--yes` skips it and is required without a terminal:

```sh
ev sessions delete ID
ev sessions delete --yes ID
```

Implementation: [lifecycle.rs](../crates/ev-session/src/lifecycle.rs).

## Volumes

A volume handle identifies a server-owned directory; find it with `ev volumes`.
Replace `H` with a full handle and `MACHINE` with a source the server can reach.

| Command | Result or refusal |
| --- | --- |
| `ev volumes` | List handles, creation times, copy modes, and descriptions. |
| `ev volumes show H` | Show one volume's summary, path, and labels. |
| `ev volumes remove H` | Remove a volume unless a session owns it or an open session works in it. Session-owned volumes require `ev sessions delete`, even after archive. |
| `ev volumes export H > output.tar` | Write a tar stream to standard output; refuse when standard output is a terminal or the source is still in use. |
| `ev volumes pull MACHINE H` | Copy from another machine into the selected server and print the handle; the source must not be in use. |

All forms accept `--remote NAME` to select the server. For `pull`, that is
the destination; the CLI must connect over that server's Unix socket.
The local connection, `ssh:` machines (see [Machines](remote.md#machines)),
and `vm:` endpoints for a microVM (see [MicroVMs](microvms.md)) use sockets.
Destinations reached over the network, including saved remotes and
Tailscale machines, return 403 `forbidden`. Run `pull` on the destination
machine instead; see [Reach the server](http-api.md#reach-the-server).

Listing and inspection do not require archive. Before copying, exporting,
or pulling a source volume, archive every session that owns or works in it
and finish any pod archive cleanup.

See [Volumes](volumes.md) for preparation, copy modes, and transfer
semantics, and [HTTP API routes](http-api-routes.md) for route access rules.
Implementation: [ev-cli/volumes.rs](../crates/ev-cli/src/volumes.rs),
[ev-session/volumes.rs](../crates/ev-session/src/volumes.rs), and
[routes.rs](../crates/ev-server/src/routes.rs).

## Pitfalls and invariants

- `idle` describes model work, not whether every shell process has exited.
- Copy or export output you need before deleting its session and volume.
