# Subagents

The `subagent` tool is a capability a session offers its model for
delegating a self-contained task to a child session. The child starts with
fresh context and can work while the parent continues. Ask the model to
delegate bounded implementation, investigation, or review tasks. Read
[Sessions](sessions.md) and [Session tools](tools.md) first. Not every
session offers `subagent`. [Tool availability](tools.md#tool-availability)
lists which sessions do, including sessions on a hosted runtime, where
Claude Code runs the model and tool loop instead of ev's native loop.

## Scheduling and results

A parent schedules a child. A root has no parent; it and its descendants
form a task tree. The ev server owns sessions, so detaching a client does
not stop their work. Children can schedule children of their own.

An approval is a person's yes or no on one pending tool call; see
[Permissions and approvals](getting-started.md#permissions-and-approvals).

```mermaid
flowchart TD
    H["Human"]
    R["Root session: shared limit, default 50"]
    P["Parent session"]
    C["Child session"]
    G["Grandchild session"]
    R -->|"subagent task, wait, stop"| P
    P -->|"subagent task, wait, stop"| C
    C -->|"subagent task, wait, stop"| G
    H <-.->|"approval request and answer"| R
    P -.->|"forward approval"| R
    C -.->|"forward approval"| P
    G -.->|"forward approval"| C
    C -.->|"request capacity"| R
```

Tell the model to include a working directory, context, allowed changes,
verification, and stop conditions. Children do not inherit parent messages.

Keep one writer per checkout. Forks are independent continuations from a
recorded message (see [Forks](ev-view/forks.md)); they and child sessions can
share files. Session boundaries do not isolate files.

Only a root session offers the `ask` tool, which asks the human 1 to 4
questions and waits.
A child starts in its parent's permission mode on any machine: `full-access`
(the default) skips ordinary approvals; `ask` requests approval before
commands and file changes, not every call. A child's tool approvals still
reach the human: each parent raises its child's pending approval as its own
and withdraws it when the child stops waiting.

Parameters: [delegation.rs](../crates/ev-session/src/delegation.rs).

| Field | Meaning |
| --- | --- |
| `task` | Start a new task: 1 byte to 32 KiB, with at least one non-whitespace character. Do not combine it with `session` or `action`. |
| `session` | The child's session ID, which a new task returns (its handle). Omit `task` to wait; add `action: "stop"` to request cancellation. |
| `action` | `stop` requests cancellation. `models`, with optional `machine`, lists the executing server's provider choices. |
| `machine` | Run on that machine's server; omission means this server. The child sees the executing server's files and environment. See [Machines](remote.md#machines). |
| `cwd` | The child's working directory. Locally, omission uses the parent's directory; `launch_child` in [follow.rs](../crates/ev-session/src/delegation/follow.rs) resolves defaults. Remotely, omission uses that server's default directory; `create` in [ev-server/src/sessions.rs](../crates/ev-server/src/sessions.rs) resolves defaults. |
| `provider`, `model`, `effort` | Select the provider, model, and effort. Omitted fields start from the executing server's defaults, not the parent's selection. See [Connections and roles](providers.md#connections-and-roles). |
| `max_active_subagents` | Set the shared tree limit for a new task. The default is 50; valid overrides are integers from 1 to 4294967295. `SubagentBudget` in [subagent_budget.rs](../crates/ev-protocol/src/subagent_budget.rs) defines and tracks this limit. |

Provider overrides can reset model selection, so specify `provider` and
`model` together to pin a model.

Only the immediate parent can wait, request a stop, and receive its child's
automatic task result.

| Operation | Arguments | Response |
| --- | --- | --- |
| Start | `task`, without `session` or `action` | Returns the child's session ID (its handle) promptly with status `starting`. This confirms scheduling, not admission, the root's decision to allow the launch under the [Shared budget and durable admission](#shared-budget-and-durable-admission) rules. By the time the model sees the handle, the root may have admitted the child and the child may be running. Refusal or launch failure arrives later as status and result. |
| Wait | `session`, without `task` | Returns within 60 s, or earlier for completion, cancellation, steering input (a message redirecting active work), or queued peer mail (a message from another session; see [Passive peer access](#passive-peer-access)). Check the returned status: a timeout does not stop the child. |
| Stop | `action: "stop"` and `session` | Reports `interrupted` and `stop requested`, not proof the child ended. Targets an existing child, not a pending launch; can fail before creation or while the child is unavailable. |

Delegations are `starting`, `running`, or `unreachable` in progress, and end
as `done`, `error`, or `interrupted`. Refused admission ends as `error`.
`unreachable` means the parent cannot verify admission, launch a remote
child, or observe remote progress. The parent keeps retrying.

A turn runs from the input a model receives to its final reply. Results
arrive automatically at a safe turn boundary, where the server incorporates
queued input before the next model call. `steer` in
[runtime.rs](../crates/ev-session/src/runtime.rs) delivers queued results
at that boundary. If the parent is idle, a finished child's result starts a
new parent turn that delivers it. Peer mail never does this: it has a
delivery receipt rather than a task result. This sequence shows one possible
ordering with progress mail through `session_send`; see
[Passive peer access](#passive-peer-access). The parent and root can run on
the same server:

```mermaid
sequenceDiagram
    participant P as Parent model
    participant S as Parent server
    participant R as Root server
    participant C as Child session
    P->>S: subagent(task)
    S-->>P: Handle with status starting
    S->>R: Reserve shared budget
    R-->>S: Durable admission decision
    S->>C: Create child and submit task
    C->>S: Send progress with session_send
    S-->>C: accepted receipt, not completed work
    P->>S: subagent(session), wait
    C-->>S: Terminal task outcome
    S-->>P: Task result at next safe turn boundary
```

## Shared budget and durable admission

All descendants share one active-subagent limit, which defaults to 50. Any
session can raise or lower it with `max_active_subagents` on a new task. The
change takes effect at the root's decision, even if that task is refused.
Lowering it cancels nothing; new tasks need capacity or a higher limit.

A reservation is the root's per-launch record of its capacity decision.
An admitted reservation holds a slot, one unit of the shared limit.

Admission walks from the scheduling parent up to the root, both included,
and checks at most 128 sessions. A launch from a deeper parent chain stays
`unreachable` and keeps retrying without reaching the root.

Refused tasks never launch; the root keeps each refusal for internal
retries. Start a new task after capacity changes.

Internal retries and server restarts do not create a second child or queue
the same task twice. The parent first records the task and requested limit
in its journal, the server's append-only, durable session record. This
launch intent fixes the child ID from the parent session ID and `subagent`
tool call ID. The parent's background launch task reserves root capacity,
creates the child, submits the task, and observes its outcome. The child
accepts the task when it records the submitted task in its own journal.

Slots stay held for `starting`, `running`, or `unreachable` launches and
unverified outcomes. The root journals each reservation and releases a slot
only after verifying one of:

- The delegated task's first terminal outcome: completion, failure, or
  interruption.
- The child's archive with no accepted task, both read from one snapshot of
  the child's journal.
- Proven pre-launch failure and child journal absence.

Parent completion, a timeout, a missing journal alone, and a stop request
are not release proof. A retry after release can observe existing accepted
work, but cannot recreate a missing child or resubmit an unaccepted task.
`Coordinator` in
[ev-session/src/coordination.rs](../crates/ev-session/src/coordination.rs)
verifies this evidence; `release_verified_subagent` in
[root_ledger.rs](../crates/ev-session/src/root_ledger.rs) records release.

Release is lazy: a finished task keeps its slot until the root reconciles
reservations against task evidence. Reconciliation runs during reservation
attempts, `session_self` tool calls, and checks before archiving or deletion;
see [Archiving and deletion fences](#archiving-and-deletion-fences).
`session_self` reports the calling session's identity, tools, and tree
status; see [Reading tree status](#reading-tree-status). Before deciding, a
new reservation attempt allows up to 500 ms to check retained reservations.
That pass can miss finished children, leaving a full tree and causing a
refusal. Call `session_self` before starting another task after a refusal.

Forks are independent roots with fresh default budgets and no source child
handles or reservations.

## Reading tree status

`session_self` reports `active_children` for direct, unfinished delegations
separately from the shared tree. There is no separate per-parent limit;
`max_active_children` is `null`. Its `subagent_tree` object reports:

| Field | Meaning |
| --- | --- |
| `root` | The tree root's session and machine address. |
| `limit` | The current shared limit. |
| `active_reservations` | Retained slots, including uncertain launches. |
| `available` | Whether reconciliation completed without unresolved evidence. |
| `notes` | Errors or reasons the server retained reservations. |

If shared status cannot be obtained, `root`, `limit`, and
`active_reservations` are `null`, with `available: false` and the error in
`notes`. Incomplete reconciliation can return real counts with
`available: false`; neither case means zero usage. `identity` in
[tools.rs](../crates/ev-session/src/peers/tools.rs) builds this response.

## Archiving and deletion fences

A fence checks whether archiving or deletion can proceed before the
server records that change. Archiving rejects a parent with unfinished
launches or children; a root also reconciles and rejects unresolved
reservations. `preflight_subagent_close` and `preflight_subagent_delete` in
[lifecycle.rs](../crates/ev-session/src/lifecycle.rs) implement these checks.
See [Archive and delete](sessions.md#archive-and-delete) for commands.

Deletion needs the root's release acknowledgment for the session and its
owned launches. Delete dependent sessions first, including remote children
whose tasks released capacity. The parent must prove remote journals absent;
timeouts and ambiguous not-found responses retain parent and child records.
Refused reservations authorize no child and need no remote absence check.

When archiving or deletion refuses, wait for the child's task, stop the
child through its immediate parent, or reconnect the unreachable machine,
then retry. The fences retain evidence while machines cannot communicate.

An archived root responds with `admission_closed` to new descendant
launches. The parent records an error without starting the child. Fork an
open descendant for an independent tree. A retry of a launch the root
decided before archiving still gets that recorded decision.
A 410 `closed` error, timeout, or transport failure alone does not prove
non-admission: the original launch stays retryable and counted.

Server shutdown does not archive sessions or discard launch intents.
Loading the parent after restart resumes unfinished delegations.

## Passive peer access

Peer tools inspect and message sessions without taking control, the right
of one client to drive a session; see [Control](getting-started.md#control).

| Tool | Purpose |
| --- | --- |
| `session_list` | List the verified tree across machines with `scope: "tree"` (the default), or one machine with `scope: "machine"`. |
| `session_read` | Read bounded public records: message text and tool-result excerpts, without tool arguments or attachment bytes. |
| `session_send` | Send one message to 1 to 20 explicit sessions. Supply `text` and a caller-chosen `key` for safe retries. Optional `evidence` cites `session_read` records by source session ID, `seq` (sequence number), and `digest` (content fingerprint). |
| `session_attention` | Inspect what waits on the calling session: undelivered peer mail, child sessions and their results, background shell processes, and forwarded approvals, without consuming anything. |

[ev-tools/src/sessions.rs](../crates/ev-tools/src/sessions.rs) defines these
interfaces; `public_record` in
[peers.rs](../crates/ev-session/src/peers.rs) defines the shared records.

Tree access requires matching parent and child records at every step to a
common root. The root's retained member list supplies candidates, not access
rights: each target, including the root, needs a verified parent chain.
Incomplete or unreachable checks appear in tree-list notes and grant no
tree access. Knowing a session ID or sharing a directory proves nothing.
These checks do not load, recover, reconcile, or wake sessions.

Mail is durable data, not a human request. It does not wake an idle
recipient or take control. Each recipient gets `accepted`, `rejected`, or
`unknown`. An `accepted` receipt proves durable delivery, not consumption
or completed work. After a lost response or `unknown` result, retry with
the same key, text, and evidence. The retry reuses the saved evidence
excerpts; a changed payload under that key is refused. `send_peers` in
[tools.rs](../crates/ev-session/src/peers/tools.rs) implements this contract.

Outside-tree access follows `approvals.sessions` in `settings.json`; see
[Settings file](providers.md#settings-file). Fields take `allow` (the
default), `ask` (human approval even in `full-access` mode), or `deny`.
`allow` permits access. `deny` fails the tool call with
`cross-session access denied by approvals.sessions.<field>`, where `<field>`
names the policy field. A missing `settings.json` uses `allow` for all three
fields. An unreadable file, a file over 1 MiB, or invalid policy, including
unknown fields under `approvals.sessions`, makes every governed tool call
fail with an error naming `settings.json`, not an HTTP status.

| Field under `approvals.sessions` | Governs |
| --- | --- |
| `list_machine` | Listing all sessions on one machine with `scope: "machine"`. |
| `read_outside_tree` | Reading public records outside the verified task tree, including evidence attached to mail. |
| `send_outside_tree` | Sending mail to recipients outside the verified task tree. |

Outside-tree evidence follows `read_outside_tree` independently of the
recipient policy, including retries. Failed membership verification does
not bypass these settings. `Sessions` in
[policy.rs](../crates/ev-session/src/peers/policy.rs) defines the policy.

## Server coordination protocol

Any client with server access can call `POST /v1/sessions/{id}/coordination`;
see [Reach the server](http-api.md#reach-the-server). Servers use it to
verify parent chains, task evidence, and budget decisions, without separate
cryptographic parent authentication. Bodies use an `action` tag with a
64 KiB ceiling; responses use `{kind, value}`. See
[HTTP API routes](http-api-routes.md) for the route list.

| Request `action` | Purpose | Response `kind` | Can load sessions? |
| --- | --- | --- | --- |
| `identity` | Read a session's parent and durable `closed` state. | `identity` | No |
| `members` | Read the root's retained list of candidate tree members. | `members` | No |
| `binding` | Read the parent's recorded delegation for one child and `subagent` tool call ID. | `binding` | No |
| `task` | Read acceptance and the first outcome of a given task; `task_absent` proves journal absence. | `task` or `task_absent` | No |
| `resume_binding` | Read the same record as `binding`, but may load the parent and resume its delegations. | `binding` | Yes |
| `reserve` | Ask the root to admit a launch under the shared budget. | `reservation` or `admission_closed` | Yes |
| `status` | Read reconciled shared-budget status for a verified member. | `status` | Yes |

`task_absent` proves journal absence, not a transport failure. Identity
evidence includes durable `closed` state from the same journal snapshot as
task acceptance. An `admission_closed` response echoes the exact rejected
request in `value`; only this root-checked response proves non-admission
for that launch. A 410 `closed` error alone does not.

`CoordinationRequest` and `CoordinationResponse` in
[ev-protocol/src/coordination.rs](../crates/ev-protocol/src/coordination.rs)
define the messages; [routes.rs](../crates/ev-server/src/routes.rs) sets the
body limit. The mutating actions can load sessions and reconcile durable
work, but cannot make unchecked reservation changes.
