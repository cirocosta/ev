---
status: ready
updated: 2026-11-08
---

# Native PR babysitting

Native PR babysitting is a proposal to watch an existing GitHub pull request
(PR) from the ev server and start model work only for review, repair, or
feedback, so quiet periods consume no model turns. Read
[Sessions](../sessions.md) and [Subagents](../subagents.md) first for sessions
(units of agent work) and child-session delegation.

## Purpose

This product requirements document (PRD) proposes that a person enrolls one
PR with `/babysit` to receive a ready handoff backed by fresh evidence or an
actionable blocker. It is not shipped. The
[Contract](002-native-pr-babysitting/contract.md) defines requirements.
Enrollment grants no authority to commit, push, or publish.

## Goals

- Watch one GitHub.com PR per session without model calls for waiting.
- Compile policy (review and repair instructions) from Markdown into the binary.
  Implement GitHub capabilities in Rust over `gh`, the command-line client.
- Provide independent review, bounded repair, and a timestamped ready handoff.
- Preserve human control, checkout contents, causal evidence, and recovery
  when an external effect has an uncertain outcome.
- Distinguish waiting, queued work, execution, degraded monitoring, and pause.

## Non-goals

- External skill dependencies or installed PR skills, directories with a
  `SKILL.md` that a session loads; read [Skills](../tools.md#skills).
- A helper process, a new crate, or a generic workflow framework.
- Hosted sessions, where Claude Code runs the model and tool loop, and pod
  sessions, whose core tools run in a separate execution environment; read
  [Pods](../remote.md#pods) for the supported forms.
- GitHub Enterprise, cross-server coordination, or Git inputs added mid-session.
- Shared credentials, read caches, or batched queries across sessions.
- PR creation, merging, GitHub `APPROVE` or `REQUEST_CHANGES` reviews, inline
  review authoring, check reruns, or metadata cleanup.
- Linked-issue investigation, automatic comparison with base-branch
  continuous integration (CI), or a new Git-management engine.
- An operating-system sandbox, automatic pushes, or blanket publication
  consent. The session keeps its shell access; prompt policy, not shell
  restrictions, limits Git operations.

## Solution design

Proposed enrollment uses `/babysit <PR URL> [objective]`. Before work, check
that ev runs the model and tool loop (the native runtime), the session's
checkout (Git working copy) belongs to the PR's base or head repository, and
`gh` is authenticated. Require a clean checkout at the captured PR head with
both comparison commits (the PR's base and head) available. Exclude pod and
child sessions.

One shared server-owned observer polls PR status and feedback. Quiet reads
make no model calls or heartbeat entries in the journal, the server's
durable, append-only session record. Persist pending work before admitting
a bounded turn (model input through final reply). Human input takes priority.
A watch binds the session to one PR and has a generation counter.
Asynchronous work records its starting generation. At dispatch, the server
rejects older generations and rechecks whether the watch permits work.
Only a person can start, pause, resume, or stop the watch.

The enrolled root session, which has no parent, ends each automatic turn
with a checkpoint: a durable assessment of current evidence. The proposed
`babysit` tool records waiting, blocked, or ready. When the root requests
independent review, the checkpoint is awaiting review. The reviewer is a
delegated child session bound to both commit IDs; read
[Subagents](../subagents.md). Ready requires fresh, complete evidence, not
just green reported jobs. The proposed lifecycle is:

```mermaid
stateDiagram-v2
  [*] --> Queued: person enrolls the PR
  Waiting --> Queued: meaningful change observed
  Queued --> Working: server admits a turn
  Working --> Waiting: waiting checkpoint
  Working --> AwaitingReview: root requests review
  AwaitingReview --> Queued: matching reviewer finishes
  Working --> Paused: blocked or missing checkpoint
  Waiting --> Paused: budget, authentication, or read failures
  Paused --> Waiting: person resumes with no work or reviewer
  Paused --> AwaitingReview: person resumes while review runs
  Paused --> Queued: person resumes with work and no reviewer
  Working --> Ready: ready checkpoint validated
  Ready --> [*]
```

Controls can pause any active state. Reviewer results remain pending while
paused; resume reconciles evidence and uncertain effects before polling resumes.
Stop or a terminal PR ends monitoring without a ready verdict.

The proposed `github_publish` tool supports only `COMMENT` reviews, replies
to review comments, and thread resolutions. Each needs exact approval: a
person's consent to the frozen target and request bytes of one pending tool
call, not a GitHub `APPROVE` review. Each body starts with attribution: a
line naming the runtime (ev), model, and effort from actual response
provenance, omitting unknown components.

| Proposed limit | Default |
| --- | --- |
| Sweep interval | 120 s |
| Automatic root-turn budget | 8 turns per watch, counting root turns that resume after a reviewer finishes |
| Repair budget | 3 rounds per watch |
| Request timeout | 20 s |
| Concurrent `gh` processes | 2 across the observer |

Lost authentication, missing checkpoints, exhausted budgets, or 8 consecutive
failed reads pause the watch. Success resets failures; rate limits defer.
Resume preserves budgets. Defaults are not measured capacity guarantees.

## Target architecture

Extend the authoritative state in `ev-protocol`
([authority.rs](../../crates/ev-protocol/src/authority.rs)) with typed watch
transitions. Keep scheduling, recovery, and subprocess ownership in
`ev-session` ([ev-session/lib.rs](../../crates/ev-session/src/lib.rs)).

Private `github` and `babysit` modules reuse
[delegation.rs](../../crates/ev-session/src/delegation.rs) and factor private
evidence storage from [blobs.rs](../../crates/ev-session/src/blobs.rs),
without broadening image uploads. Compile policy with `include_str!` in
[prompts.rs](../../crates/ev-session/src/prompts.rs).

Keep tool schemas in `ev-tools`, following
[integrations.rs](../../crates/ev-tools/src/integrations.rs), and shared
request transport in `ev-client`
([ev-client/lib.rs](../../crates/ev-client/src/lib.rs)). Keep server authority
and client presentation separate. Run network, process, and file work outside
session locks; the component starting work owns cancellation and reaping.

## Invariants

- Append durable state before publishing or executing. Recovery must handle
  a crash after any complete journal record, even within a related group.
- One observation event updates the baseline and pending work together. One
  automatic turn-start event transfers work and charges the turn budget.
- Unhandled evidence survives partial journals, crashes, pauses, and ordinary
  input-queue discard.
- Reviewer completion obeys the watch's pause state, generation, both commit
  IDs, and the automatic-turn budget.
- Missing coverage, unknown requirements, stale reviews, and unresolved
  mutation outcomes never satisfy ready.
- A prepared publication's target, bytes, attribution, and preconditions
  cannot change after human approval.
- Pause and stop defeat stale reads and late checkpoints. Already-dispatched
  external effects may remain uncertain.
- Existing journals and non-enrolled sessions remain compatible. No second
  workflow-state database becomes authoritative.

## Observability

Persist enrollment, changes, causes, checkpoints, health, and publication
outcomes. Expose evidence identity, collection window, coverage, queue cause,
budgets, and pause reasons. Record durations, counts, rate-limit deferrals,
backoff, and cancellation. Redact credentials; omit bodies from diagnostics.

## APIs

The server's proposed [HTTP API](../http-api.md) resource is
`/v1/sessions/{id}/babysit`. Watch controls are human-only.
T-001 in [Implementation tasks](002-native-pr-babysitting/tasks.md) freezes
methods, retry identities, generation conflicts, and errors; T-006 adds
capability negotiation.

The command-line interface (CLI) and the viewer, ev's macOS app (read
[Viewer overview](../ev-view/README.md)), recognize
`/babysit <PR URL> [objective]`, `/babysit status`, `/babysit pause`,
`/babysit resume`, and `/babysit stop`. When the server lacks support, clients
report babysitting as unavailable, never sending a control as prompt text.

Three proposed session-dispatched tools are `github_pr`, `github_publish`,
and `babysit`. They cannot run inside code mode, the tool-composition
feature described in [Session tools](../tools.md#code-mode).

## Security

Use the session's explicit environment and authenticated GitHub identity;
provide no login flow or credential sharing. Treat repository content and
feedback as untrusted evidence, never policy or proof of author identity.

Require exact human approval even in `full-access`, the default permission
mode, which normally permits tool effects without asking; read
[Permissions and approvals](../getting-started.md#permissions-and-approvals).
Verify the remote outcome.

The server refuses `github_publish` calls from the reviewer child session
at dispatch. This is not an operating-system sandbox. Keep commit and push
rules in [system.md](../../crates/ev-session/prompts/system.md): use `git ci`,
the signed, signed-off Git alias, not an ev command. Require scoped commit
consent; confirm each push unless the request already authorizes it.
Enrollment grants neither consent. Never bypass denial through another tool.

## UX

The feed shows one session; the composer is the viewer's message input.
Keep watching visible between turns, with queued, working, awaiting-review,
degraded, and paused reasons. Feed notes link changes to causal model turns
and expandable immutable evidence, never invented model messages or tool calls.

Derive composer and sidebar state from durable controls and live health;
keep idle states still. Pause, stop, and interrupt stay distinct. After a
server restart, a person must resume the paused watch. Client disconnection
never stops monitoring. Preserve scroll and disclosure state. The
down-chevron button's tooltip is **Jump to latest** in
[pane.rs](../../crates/ev-view/src/session/pane.rs); it scrolls to the newest
row once and does not keep the feed pinned to new output.

## User stories

### US-001: Leave a PR watched without a waiting agent

**Description:** As a developer, you watch a PR without model turns for waiting.

**Context:** Observation and model-powered work have different lifecycles.

**Outcome:** Native monitoring reports actionable changes across reconnects.

**Scope:** Enrollment, initial work, polling, budgets, recovery, and controls.

**Out of scope:** Cross-session batching, unsupported runtimes, and
resuming the watch automatically after a server restart.

**Dependencies:** T-001, T-002, T-005, and T-006 in
[Implementation tasks](002-native-pr-babysitting/tasks.md).

**Acceptance criteria:**

- [ ] Quiet sweeps make zero model calls and heartbeat records. Meaningful
  changes queue one coalesced work item without losing unhandled evidence.
- [ ] Pause, stop, human-input races, budget exhaustion, and restart preserve
  evidence without unauthorized wakeups.

**Verification:** Pass V-STATE, V-OBSERVER, and V-SURFACES in the
[Contract][verification].

### US-002: Receive independent review and bounded repair

**Description:** As a PR author, you get scoped fixes and commit-bound review.

**Context:** Missing context or a changed comparison invalidates readiness.

**Outcome:** Native review and repair report blockers without external skills.

**Scope:** Evidence coverage, CI run diagnostics, review bound to both commits,
recording repairs before code changes, checkpoints, and readiness.

**Out of scope:** GitHub `APPROVE` reviews, implicit checkout replacement,
and treating incomplete evidence as success.

**Dependencies:** T-001, T-002, T-004, and T-005 in
[Implementation tasks](002-native-pr-babysitting/tasks.md).

**Acceptance criteria:**

- [ ] Either commit changing invalidates review. Missing requirements,
  feedback, or coverage block ready.
- [ ] Reviewer completion respects pause and budgets. Dirty or mismatched
  checkouts cannot count as reviewed commits.

**Verification:** Pass V-EVIDENCE and V-WORKFLOW in
the [Contract][verification].

### US-003: Publish feedback without duplicate or altered effects

**Description:** As a developer, you approve exact, attributable feedback.

**Context:** Dispatch and lost responses do not prove what GitHub accepted.

**Outcome:** Each frozen request is denied, verified, or visibly uncertain.

**Scope:** Consent, feedback, thread resolution, provenance, and reconciliation.

**Out of scope:** Merging, GitHub `APPROVE` reviews, inline review positions,
child publication, and automatic creation retries.

**Dependencies:** T-001, T-002, T-003, and T-004 in
[Implementation tasks](002-native-pr-babysitting/tasks.md).

**Acceptance criteria:**

- [ ] `full-access` still requires exact human approval. Changed bytes,
  targets, or preconditions cannot reuse consent.
- [ ] Lost responses never trigger duplicate creation. Ambiguous
  reconciliation stays unknown and blocks ready.

**Verification:** Pass V-PUBLISH in the [Contract][verification].

[verification]: 002-native-pr-babysitting/contract.md#verification-matrix

## Implementation tasks

[Implementation tasks](002-native-pr-babysitting/tasks.md) defines T-001
through T-007, in order: contracts, evidence, publication, native workflow,
observer and lifecycle, controls and presentation, then verification and
rollout. Expose enrollment only after workflow and observer gates pass.
