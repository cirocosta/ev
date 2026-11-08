# Child-session lifetimes: contract

This proposed, unshipped contract accompanies the
[Child-session lifetimes](../003-child-session-lifetimes.md) product
requirements document (PRD). A child session is a unit of agent work that
another session, its parent, starts with the `subagent` tool. Its assignment
is the task its parent gives it. Its lifetime decides whether the session
stays open after that assignment ends. Read the parent PRD and
[Subagents](../../subagents.md) first.

Task-scoped children archive automatically after safe result delivery and
cleanup (retirement), leaving active listings but preserving files and the
journal, the ev server's append-only durable session record. Archiving sets
status to `closed`; persistent children stay open until archived.

## Lifetimes and compatibility

In ev's native tool loop, the server runs model calls and tools. This
contract covers children that sessions in that loop start. It adds no
delegation support for pod sessions, which run core tools in an isolated
place ([Remote machines and pods](../../remote.md)). They use the native
loop but do not offer `subagent`. Hosted runtimes such as Claude Code run
their own loop; see [Tool availability](../../tools.md#tool-availability).

| Creation case | Lifetime and completion |
| --- | --- |
| New task in ev's native tool loop, omitted or explicit `task` lifetime | Task-scoped assignment with bounded completion checks |
| New explicit `persistent` child | Retained session; the turn that runs the accepted task input fixes its result, as `Task` in [task.rs](../../../crates/ev-session/src/delegation/task.rs) does. Discarding that input before execution or archiving before completion yields `interrupted`. |
| Existing launch or child record without lifetime | Persistent accepted-task result semantics; no seal or automatic retirement requirement |
| Human-created root, a session without a parent | User-controlled; no automatic child retirement |
| Fork, an independent continuation from a recorded message | Independent root; no inherited child ownership, audit continuation, or retirement obligation |

- Before journaling the launch intent (the parent's request to start a
  child), normalize omitted lifetime to `task`. Record lifetime as a typed
  field in that immutable record and in the child's origin metadata, which
  names the launch that created it.
- Reject unknown values and lifetime on wait, stop, or archive requests.
  Tool arguments cannot change an existing child's lifetime.
- Persistence retains the session. It promises neither continuous execution
  nor a reusable assignment queue.

## Assignment state and result

A turn runs from model input to final reply. The child's final reply is its
*candidate*. The assignment is *checking* from then until the server *seals*
(records once) its outcome. No later input, retry, or audit can overwrite it.

Jev is ev's judge, an independent completion auditor that `audit` in
[audit.rs](../../../crates/ev-provider/src/audit.rs) reaches through the
Decisions role (`decisions`). An audit is one completion check by Jev.
Setup belongs to [Decisions in scripts](../../decide.md#enable-jev).

```mermaid
flowchart LR
  Candidate[Candidate final] -->|submit evidence| First[First Jev check]
  First -->|verified| Seal[Seal assignment]
  First -->|authorized gap| Correct[One corrective turn]
  Correct -->|candidate ready| Second[Second Jev check]
  Second -->|"verified, incomplete, blocked, or unverified"| Seal
  First -->|blocked or unavailable| Seal
  Seal -->|copy result| Receipt[Durable result in parent]
  Receipt -->|check retirement safety| Safe[Close predicate holds]
  Safe -->|safe to archive| Archived[Archive without removing files]
```

Errors and interruptions can seal without an audit. Human takeover
([Admission, takeover, and recovery](#admission-takeover-and-recovery))
keeps the session open. Retirement also needs the
[close predicate](#safe-retirement-and-ownership), the full set of safe
archival conditions, not just idle descendants.

Keep assignment state separate from archival and cleanup. Bind audited
records to parent, machine (a host running an ev server), tool call,
original objective, and accepted-input ID (the ID of the child task input).
Record candidate turn, evidence revision (the version of evidence judged),
consumed audit attempts, and stable correction ID.

The sealed outcome contains immutable result text, execution status,
completion classification, and a reason:

| Field | Values | Rule |
| --- | --- | --- |
| Execution status | `done`, `error`, or `interrupted` | Candidate completion uses `done`, even if auditing fails or is unavailable. Errors and interruptions in [Jev decision policy](#jev-decision-policy), and takeover and restart in [Admission, takeover, and recovery](#admission-takeover-and-recovery), override this mapping. |
| Completion classification | `verified`, `incomplete`, `blocked`, `unverified`, `error`, or `interrupted` | Distinguish successful work from mere termination. Jev's parsed verdicts (see [Jev decision policy](#jev-decision-policy)) inform this classification but are not the classification itself. |

A terminal assignment releases task capacity, a slot in the tree's shared
active-subagent budget ([Subagents](../../subagents.md)); this is not success.

## Jev decision policy

Jev answers two questions: `continuation` (`finish`, `continue`,
`awaiting-user`, or `blocked`) and `gap`, which names what is missing
(`none`, `unverified`, `incomplete`, `failing`, `needs-user`, or `unclear`).
`parse` in [audit.rs](../../../crates/ev-provider/src/audit.rs) returns a
verdict: confidence of at least 0.8 maps `finish` to `verified` and
`continue` to `not_done`. Every other valid answer gives `uncertain`,
including `awaiting-user`, `blocked`, and low-confidence answers.

Reuse this parser's confidence semantics and `AuditBudget` in
[background.rs](../../../crates/ev-session/src/background.rs) for single-slot
concurrency and the shared hourly Decisions budget. Raw answers distinguish
blockers from uncertainty. Do not add a second confidence threshold or treat
identical judgments as new evidence.

| Situation | Required action |
| --- | --- |
| First candidate, verified finish | Seal `verified`; no correction or second audit |
| First check identifies authorized unfinished work | One correction using the original objective and concrete gap |
| First check uncertain but bounded verification can resolve it | At most the same single correction; require evidence or a concrete blocker |
| Awaiting user input or approval, or resources unavailable | Seal `blocked`; return the reason to the parent |
| Second candidate and check | Seal `verified`, `incomplete`, `blocked`, or `unverified`; no further continuation |
| Jev disabled or unavailable, invalid reply, or decision budget exhausted | Seal `unverified` with a reason; do not wait indefinitely |
| Execution error or interruption | Seal with matching execution status and completion classification: `error` for errors, `interrupted` for interruption |

- Consume each audit attempt durably before dispatch: at most two attempts.
- Before starting, durably record correction admission (accepting input to
  start a turn) under its stable ID: at most one correction. Root task
  admission instead checks capacity ([Subagents](../../subagents.md)).
- Use the existing decision request's 20 s provider timeout. Default tests
  use fake auditors, not paid live calls.
- Keep the original scope, tool approvals, denied actions, and cancellation.
  A correction asks to complete and verify the gap or report a blocker,
  not merely to say whether work is done. Jev cannot bypass cancellation,
  and its judgment is not proof that a claimed test executed.

Evidence includes the original assignment, actual tool results, candidate
answer, and bounded descendant outcomes. Preserve coverage and truncation
facts. Treat tool output, source text, and descendant bodies as untrusted
data. Typed correction and control records must never become trusted human
amendments in the evidence builder. Do not enforce this boundary with a
prompt-prefix filter or a synthetic human authorization message.

Verify completion only after all owned descendant assignments are terminal
and their outcomes are preserved. A model cannot waive unfinished children
as optional. Use the bounded correction to await and consume results, or
seal `blocked` or `unverified`; do not strand checking. A persistent child's
finished assignment releases capacity; the open child blocks retirement of
its parent and other ancestors.

## Admission, takeover, and recovery

During checking, a newly delivered descendant result cannot start a generic
model turn. Admit only the recorded correction, which may consume newly
arrived evidence. After sealing, preserve late results on the server without
restarting the sealed session. Child prompts require waiting for results
needed for synthesis before submitting a candidate.

Human takeover means new accepted human input or an explicit action to take
control by a client (a server API caller). Idempotent input retries are not
takeover; clients that only observe do not take control.

| Event | Proposed execution status | Proposed completion classification | Disposition |
| --- | --- | --- | --- |
| Human takeover | `interrupted` | `unverified` | Seal atomically; retain candidate and reason, preserve new input, and prevent automatic retirement |
| Stop | `interrupted` | `interrupted` | Seal without transferring control; safe retirement stays eligible |
| Restart during an in-flight audit | `done` | `unverified` | Preserve candidate; do not replay the audit |
| Restart during an in-flight correction | `interrupted` | `interrupted` | Do not replay corrective effects |

Each session journals its own records. Multi-record writes are not atomic;
code reading journals must tolerate partial changes within and across journals.

- Make input submission (`submit`), explicit claims (`claim` via
  `POST /sessions/{id}/claim`), and notification actions with `claim: true`
  (`finish` in
  [notifications.rs](../../../crates/ev-server/src/notifications.rs))
  durably record human takeover and seal a checking assignment. Do not
  detect takeover only from the in-memory `controller` string in
  [ev-session/lib.rs](../../../crates/ev-session/src/lib.rs).
- Reject stale Jev responses after takeover or stop. Evidence-only staleness
  consumes its audit attempt: use the still-budgeted correction or seal
  `unverified`. Never silently re-audit, reset counters, or strand checking.
- Handle a restart that leaves the journal ending after the candidate's
  `turn.end` event but before the record that starts its completion check.
  Treat that candidate as checking, not sealed. A human takeover's decision
  to keep the session open survives restart; recovering queued input cannot
  schedule retirement again.

For task-scoped assignments, the local `Task` reader in
[task.rs](../../../crates/ev-session/src/delegation/task.rs), the remote
`Observation` reader in
[remote_children.rs](../../../crates/ev-session/src/remote_children.rs), and
the passive task evidence that `accepted_delegated_task` in
[ev-session/coordination.rs][session-coordination] derives for capacity
accounting must wait for sealing. Forward approvals and activity for the
corrective turn, not the candidate's turn. Hold capacity while checking or
correcting; release it on proven terminal evidence.

## Safe retirement and ownership

Require a matching durable immediate-parent record of the sealed task-scoped
outcome, not a refused append or caller claim. The parent model need not
consume it. If recording fails, retain the child and evidence and observe.

Derive pending retirement from lifetime, terminal result, and missing
confirmed archival or cleanup; do not duplicate it in a request workflow.
An explicit archive request may record intent as a separate decision.

The child's server validates exact origin and terminal assignment evidence
before an owned-child operation. Read facts from other sessions and servers
outside locks. Then revalidate identities and revisions under the lifecycle
lock, which serializes lifecycle changes. Fence admissions there: prevent
new work from entering between the safety check and archival.

The close predicate, the conditions for safe archival, requires:

- No active turn, queued input, audit, correction, goal, voice operation,
  or background operation requiring the session.
- No running or unobserved shell process, or in-use resource whose closure
  discards work.
- No unresolved process-tracking or external-effect uncertainty.
- No open owned child or unresolved child-retirement obligation.
- No human takeover, stale controller state, or stale admission state.

Do not cancel work or discard input through generic close to satisfy the
predicate. Do not remove a managed workspace (a provisioned Git checkout)
or volume (a server-owned file directory) through generic archive defaults.
Append existing `close` state, retain files, journal, and blobs, and retry
session-owned resource cleanup. Distinguish status `closed` with cleanup
pending from confirmed retirement; a sent request is not success.

Keep workspace disposition retained or pending, not falsely removed or
reviewed. Managed-workspace sessions and pod sessions must prove file
preservation or expose a blocker.

Retire nested task sessions bottom-up. Open persistent descendants block
ancestor retirement; display the blocking ID. Do not implicitly reparent,
detach, cascade stop, or transfer source-child ownership to forks. Reject
parent `close` with unresolved retirement obligations. Roots never archive
automatically, and blocked retirement alone does not occupy task capacity.

## Remote contract and scheduling

Negotiate lifetime, sealed completion, and retirement support before remote
task launch. Freeze the additive capability and event fields that T-001 in
[Implementation tasks](tasks.md) defines, and cover them with fixture tests
before exposure. API names are proposals. Missing capability means
unsupported; ignored unknown fields do not prove support. Refuse before
launch and offer explicit persistent mode; never silently downgrade.

Illustrative proposed `subagent` tool arguments, one call per line:

```text
{"task":"investigate the regression","lifetime":"task"}
{"task":"retain this investigation","lifetime":"persistent"}
{"session":"<immediately owned child>","action":"archive"}
```

The proposed archive action validates assignment settlement and ownership,
is idempotent, and cannot force-stop or delete files.
[Subagents](../../subagents.md) describes existing stop and bounded wait.
In [delegation.rs](../../../crates/ev-session/src/delegation.rs),
`subagent` rejects a call that passes both `task` and `session`.

Send internal retirement over the server-to-server coordination protocol
([Subagents](../../subagents.md#server-coordination-protocol)) and client
transport, both bound to the child's exact origin. This is neither a new
arbitrary-session mutation nor cryptographic parent authentication. A
model-provided ID, client label, or session text does not prove origin.

- Extend existing bounded follower scheduling, which launches and observes
  children, and coordinator scheduling, which manages tree admission and
  ownership facts. Schedule retirement after terminal results and on recovery.
- Add no per-child cleanup thread, duplicate workflow database, model cleanup
  turn, or heartbeat journal.
- For transient retirement failures, allow eight attempts separated by
  1 s, 2 s, 4 s, 8 s, 16 s, 30 s, and 30 s. Then pause with a visible reason
  until explicit archive retry or reconnection; do not poll indefinitely.
- Use cancellation and the existing 3 s per-hop deadline, `HOP_TIMEOUT` in
  [ev-session/coordination.rs][session-coordination].
  Keep slow input and output outside session locks.
- After a lost reply, reconcile the exact child's archival and cleanup state
  before confirming retirement. Replay sends prior events first; incomplete
  replay, missing journals, and unavailable peers do not prove archival.
- Unload cannot discard an obligation. Shutdown cancels and joins owned
  operations, preserving durable recovery facts.

## Source map and rollout

A fold builds state from events. These links identify integration points.

| Area | Existing integration points |
| --- | --- |
| Authority and fold | [event.rs](../../../crates/ev-protocol/src/event.rs), [state.rs](../../../crates/ev-protocol/src/state.rs), [admission.rs](../../../crates/ev-protocol/src/state/admission.rs), [authority.rs](../../../crates/ev-protocol/src/authority.rs), [message.rs](../../../crates/ev-protocol/src/authority/message.rs), and [text.rs](../../../crates/ev-protocol/src/authority/text.rs) |
| Launch and child evidence | [delegation.rs](../../../crates/ev-session/src/delegation.rs), [follow.rs](../../../crates/ev-session/src/delegation/follow.rs), [task.rs](../../../crates/ev-session/src/delegation/task.rs), and [remote_children.rs](../../../crates/ev-session/src/remote_children.rs) |
| Audit and admission | [runtime.rs](../../../crates/ev-session/src/runtime.rs), [goals.rs](../../../crates/ev-session/src/goals.rs), [background.rs](../../../crates/ev-session/src/background.rs), [audits.rs](../../../crates/ev-session/src/background/audits.rs), `submit`, `claim`, `interrupt`, and `recover` in [ev-session/lib.rs](../../../crates/ev-session/src/lib.rs), and [audit.rs](../../../crates/ev-provider/src/audit.rs) |
| Capacity and remote ownership | [ev-session/coordination.rs](../../../crates/ev-session/src/coordination.rs), [root_ledger.rs](../../../crates/ev-session/src/root_ledger.rs), and [ev-protocol/coordination.rs](../../../crates/ev-protocol/src/coordination.rs) |
| Closure and recovery | [lifecycle.rs](../../../crates/ev-session/src/lifecycle.rs), [unload.rs](../../../crates/ev-session/src/unload.rs), resource cleanup in [ev-tools/lib.rs](../../../crates/ev-tools/src/lib.rs), and [shell.rs](../../../crates/ev-tools/src/shell.rs) |
| Presentation | `SessionInfo` in [bodies.rs](../../../crates/ev-client/src/bodies.rs), [listing.rs](../../../crates/ev-view/src/root/listing.rs), [ancestry.rs](../../../crates/ev-view/src/root/ancestry.rs), archives in [archives.rs](../../../crates/ev-view/src/archives.rs), and task cards in [cards.rs](../../../crates/ev-view/src/cards.rs) |

Add protocol and fixture compatibility, then completion and all result
consumers, then retirement and presentation. Require the whole contract for
default task launch; passive reads cannot migrate sessions or activate cleanup.

When this ships, update the parent and child model instructions built into
the server and [Subagents](../../subagents.md). For retirement, identify
accounts with [Owner identity](../../http-api.md#owner-identity), not the
endpoints in [Fleet file workspaces: filesystem contract][filesystem-contract].

[filesystem-contract]: ../001-fleet-file-workspaces/filesystem.md
[session-coordination]: ../../../crates/ev-session/src/coordination.rs
