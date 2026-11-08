---
status: ready
updated: 2026-11-08
---

# Child-session lifetimes and bounded completion

## Purpose

A child session is a unit of agent work delegated by a parent session. Its
assignment is the task the parent gives it. This product requirements document
(PRD) proposes two lifetimes: task-scoped children become eligible for
automatic archival when their assignment ends; persistent children stay open
until explicitly archived. Results and files stay reachable while active
listings show remaining work. Read [Subagents](../subagents.md) first for
current delegation behavior. The proposed policy and checks are not shipped.

[Contract](003-child-session-lifetimes/contract.md) defines the lifecycle rules;
[Verification](003-child-session-lifetimes/verification.md) defines acceptance
cases. Both are normative companions.

## Goals

- Default new children to task-scoped lifetime at every nesting level.
- Retain explicitly persistent children without promising continuous execution.
- Use at most two audits (independent checks by Jev, ev's judge) and one
  corrective turn (one model turn, from its input to final reply).
- Report unsuccessful outcomes honestly without leaving idle children open
  indefinitely.
- Preserve results, evidence, files, and human work during archival.
- Count a child's outcome as final for every result reader only when it is
  immutably recorded (sealed).

## Non-goals

- Reusable assignment queues, session pools, or repeated parent assignments to
  an existing child.
- Automatic archival of roots (sessions with no parent), time to live (TTL)
  cleanup, bulk migration of existing sessions, or workspace deletion.
- Implicit detachment, reparenting, cascading cancellation, or new permissions.
- A general workflow engine, another background service, or model-driven
  cleanup.
- Pull-request babysitting, filesystem management, or new delegation support
  for hosted runtimes or pod sessions.

## Solution design

Keep assignment completion, session lifetime, and archival separate.
For task-scoped children, a final answer is a *candidate*, not proof of
completion. To *seal* an outcome is to record immutable result text, execution
status, and completion classification in the child's journal, the ev server's
append-only durable record. [Decisions in scripts](../decide.md#enable-jev)
covers Jev setup.

A verified first audit seals immediately. The first audit seals `blocked`
without correction if the child needs user input, approval, or unavailable
resources. An actionable gap, or uncertainty that bounded verification can
resolve, permits one authorized corrective turn and one final audit. That audit
seals `verified`, `incomplete`, `blocked`, or `unverified`, with no further
continuation. Unavailable auditing seals `unverified` with a reason rather than
holding the assignment open. Errors and interruptions can seal without an
audit. [Contract] diagrams the full path from candidate to archive.

*Nonverified* means any classification other than `verified`: `incomplete`,
`blocked`, `unverified`, `error`, or `interrupted`. Use `incomplete` when
requested work remains unfinished, and `unverified` when evidence or auditing
cannot establish completion. A task-scoped assignment is *terminal* once its
outcome is sealed. A terminal assignment releases capacity, a slot in the
tree's shared active-subagent budget (see [Subagents](../subagents.md)),
without claiming successful work.

*Retirement* is automatic, non-destructive archival by the server. It
requires a sealed result durably recorded in the immediate parent, safe
resource cleanup, and no open owned descendants. The parent's model does not
need to read the result first. *Takeover* means accepted new human input or an
explicit action to take control; it ends the original assignment and prevents
automatic retirement of the human's session.

## Target architecture

The `ev-protocol` crate defines durable events such as `DelegationChange` in
[event.rs](../../crates/ev-protocol/src/event.rs). The `ev-session` crate owns
runtime coordination. Extend these boundaries rather than introducing another
workflow database or an archive flag stored only in the viewer, ev's macOS app.

Three result readers interpret child journals: the local reader (a parent
following a child on the same server), the remote reader (a parent following
a child on another machine), and a *passive reader*, which reads durable task
evidence without loading or waking the session. They need one
sealed-completion boundary:

| Current integration point | Proposed change |
| --- | --- |
| `Task` in [task.rs](../../crates/ev-session/src/delegation/task.rs) freezes the accepted task's first terminal turn | Wait for the sealed task-scoped outcome |
| `Observation` in [remote_children.rs](../../crates/ev-session/src/remote_children.rs) tracks the remote task's turn end | Read the same sealed outcome over remote transport |
| `accepted_delegated_task` in [coordination.rs](../../crates/ev-session/src/coordination.rs) derives passive task evidence with `Task` | Release capacity only from terminal assignment evidence |

A *follower* is server-owned work that launches or observes a child and
records its result in the parent. Reuse follower scheduling in
[follow.rs](../../crates/ev-session/src/delegation/follow.rs). A goal is a
user-set objective. Reuse the goal-audit plumbing in
[goals.rs](../../crates/ev-session/src/goals.rs), which repeatedly checks
completion with Jev in [audit.rs](../../crates/ev-provider/src/audit.rs).

`Session::close` in
[lifecycle.rs](../../crates/ev-session/src/lifecycle.rs) cancels work and
discards pending input, and `Manager::archive` can remove a managed workspace,
the Git checkout ev provisions for a session. Retirement needs a narrower path
that preserves files. Update admission (the root's decision to let a launch
start), recovery, all result readers, and cleanup together as specified in
[Contract].

## Invariants

- Omitted lifetime on new launches means task-scoped; existing records without
  lifetime metadata retain persistent behavior.
- Candidates neither deliver terminal results nor release assignment capacity.
- The two-audit and one-correction ceilings survive retries, takeover, and
  restart. Sealed results never change.
- Archival preserves the journal, stored artifacts, findings, and workspace
  files.
- Human input and control defeat stale audits and retirement. Never discard
  queued input to satisfy archival conditions.
- Open descendants and uncertain cleanup block automatic ancestor archival.
- Terminal assignment evidence releases capacity independently of verification
  success and session archival.
- Uncertain external effects require reconciliation, not hidden replay or
  expanded authorization.

## Observability

Expose lifetime, assignment phase, completion classification and reason, audit
and correction counts, and retirement disposition. Name any descendant or
resource blocking retirement. Show unavailable auditing, transport uncertainty,
and incomplete cleanup explicitly.

Retain unsuccessful outcomes after archival, along with audit provenance and
evidence-truncation facts. Use existing events and diagnostics; do not journal
polling heartbeats, credentials, or duplicate complete session content.

## APIs

These are proposed additions to `subagent`, whose current schema and dispatcher
are in [delegation.rs](../../crates/ev-session/src/delegation.rs):

| Addition | Contract |
| --- | --- |
| Launch-only `lifetime: task \| persistent` | Default new requests to `task`; never change an existing child's policy |
| `action: archive` | Archive a child that the immediate parent assigned, whose assignment is terminal and that is not running; do not force-stop or remove files |
| Remote capability negotiation | Require support before task-scoped launch; offer explicit persistent mode for unsupported servers, never silent fallback |

Keep wait, stop, and archive distinct. Expose typed completion and retirement
facts through session info, the `session_attention` tool, the protocol, clients,
and the viewer. Do not add an arbitrary-session archive tool or a public
filesystem endpoint. Freeze additive wire details in [T-001][tasks] before
enabling task-scoped launches; require full contract support for the default.

## Security

Validate exact parent, machine, tool-call, and accepted-input bindings plus
durable terminal evidence before retirement. Reuse account admission and
permission policy; client labels and session text do not authorize effects.

Treat the server-generated input that starts the corrective turn as server
control, not as trusted human intent in Jev evidence. Jev cannot approve
pushes, widen scope, repeat denied actions, or bypass cancellation. Lifecycle
enforcement does not sandbox arbitrary shell commands running under the same
account.

## UX

Archived children leave active listings, but parent result links still open
their journals. Sessions open in the viewer become read-only without changing
focus or forcing scroll movement. Distinguish checking and correcting from
terminal work, and verified completion from a merely finished assignment.

Show persistent lifetime and pending or blocked archival with the reason and
an explicit retry action. An open persistent descendant keeps its task-scoped
ancestors visible. Human-created roots never archive automatically.

## User stories

### US-001: Finish a child without active-session clutter

**Description:** As a delegating agent, I want completed task-scoped children
archived so active listings represent remaining work.

**Context:** Assignment completion does not imply session archival.

**Outcome:** Results stay reachable while finished children leave active lists.

**Scope:** Task lifetime, durable parent results, safe retirement, and nesting.

**Out of scope:** Deleting journals, files, or existing sessions in bulk.

**Dependencies:** [T-001, T-002, T-003, and T-004][tasks].

**Acceptance criteria:**

- [ ] An omitted lifetime retires the child only after sealing, durable parent
  receipt, and safe cleanup. Results and files remain reachable.
- [ ] Incomplete and interrupted results remain visibly unsuccessful after
  archival. Failed parent recording prevents retirement.

**Verification:** Pass
[V-DEFAULT, V-RESULT, V-RETIRE, and V-NESTED][verification].

### US-002: Explicitly retain a persistent session

**Description:** As a delegating agent, I want a persistent child so an ongoing
investigation remains available.

**Context:** Some assignments need a retained session, not continuous execution.

**Outcome:** Persistence is deliberate and visible.

**Scope:** Explicit persistent launch, immediate-parent archive, and root
control.

**Out of scope:** Reassignment, detached ownership, or automatic background
work.

**Dependencies:** [T-001, T-003, and T-004][tasks].

**Acceptance criteria:**

- [ ] Persistent children and existing children without lifetime metadata stay
  open after assignment completion. When the server unloads an idle session
  from memory, it does not archive it.
- [ ] The archive action refuses a running child and a child that the
  requesting parent did not assign. Roots never archive automatically.

**Verification:** Pass [V-DEFAULT, V-RETIRE, V-NESTED, and V-UX][verification].

### US-003: Verify completion within a bound

**Description:** As a parent, I want an independent completion check without
indefinite continuation.

**Context:** A final answer does not prove the objective is achieved.

**Outcome:** One sealed result with an honest completion classification.

**Scope:** Original objective, tool evidence, Jev, and one authorized
correction.

**Out of scope:** Self-reported proof or inheriting the full goal loop.

**Dependencies:** [T-001 and T-002][tasks].

**Acceptance criteria:**

- [ ] First-audit verification uses one audit and no correction. An unresolved
  second audit seals a nonverified result.
- [ ] Disabled or unavailable Jev, budget exhaustion, cancellation, and takeover
  cannot strand checking or reset audit and correction ceilings.

**Verification:** Pass [V-AUDIT, V-RESULT, and V-RECOVERY][verification] using
fake auditors and deterministic admission barriers.

### US-004: Preserve control and evidence across machines and failures

**Description:** As a user, I want durable lifecycle decisions so retirement
never loses my work.

**Context:** Local, remote, and passive readers need one completion boundary.

**Outcome:** Consistent results, capacity accounting, and recoverable archival.

**Scope:** Remote negotiation, validation of each child's launch binding
(parent, machine, and tool call), takeover, restart, and cleanup.

**Out of scope:** Cross-server transactions or live-platform proof from mocks.

**Dependencies:** [T-001, T-002, T-003, and T-005][tasks].

**Acceptance criteria:**

- [ ] All three readers ignore candidates and agree on sealed results. Stale
  responses cannot archive a taken-over session.
- [ ] Lost replies stay pending until reconciled. Unsupported peers refuse
  task-scoped launches before creating work.

**Verification:** Pass [V-RESULT, V-RECOVERY, V-REMOTE, and V-UX][verification].

## Implementation tasks

Implement in dependency order; [Implementation tasks][tasks] defines each task.

```mermaid
flowchart LR
  T001["T-001 Contracts"] -->|defines| T002["T-002 Completion"]
  T002 -->|enables| T003["T-003 Retirement"]
  T003 -->|enables| T004["T-004 Surfaces"]
  T004 -->|integrates into| T005["T-005 Verification"]
```

[Contract]: 003-child-session-lifetimes/contract.md
[tasks]: 003-child-session-lifetimes/tasks.md
[verification]: 003-child-session-lifetimes/verification.md
