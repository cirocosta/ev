---
status: ready
created: 2026-10-30
updated: 2026-10-30
---

# Child-session lifetimes and bounded completion

## Purpose

Make short delegated sessions disappear from active work when their assignment ends, while retaining their results and history.
Long-lived children are an explicit exception; human roots remain user-controlled.
This specifies proposed behavior, not an implemented feature or permission to publish.
Baseline inspected: `e553358efefe55233823a7a104e3832f7cf4ffe5`; reread the implementation HEAD before editing.
The [lifecycle contract](003-child-session-lifetimes/contract.md) and [verification matrix](003-child-session-lifetimes/verification.md) are normative companions.

## Goals

- Default new children to task-scoped lifetime at every nesting level.
- Retain explicitly persistent children without promising continuous execution.
- Check task completion with at most two Jev calls and one corrective model turn.
- Return verified, incomplete, blocked or unverified results without leaving idle children indefinitely open.
- Archive through the server, preserving evidence, files and human work.
- Apply the same completion boundary to local, remote and passive observers.

## Non-Goals

- Reusable worker queues, repeated parent assignments to an existing child, or session pools.
- Automatic root archival, TTL cleanup, historical bulk migration or workspace deletion.
- Implicit detachment/reparenting, cascading cancellation or permission expansion.
- A general workflow engine, another daemon, or a new model-powered cleanup agent.
- Implementing PR babysitting, filesystem management, or new hosted/pod delegation support.

## Solution Design

Keep assignment completion, session lifetime and archival as separate durable facts.
For new task-scoped assignments, a final answer is a candidate until the bounded completion gate seals an outcome.
Verified first checks finish immediately; actionable gaps permit one corrective turn followed by one final check.
Unavailable auditing produces an explicit unverified result, not a false success or an indefinitely open task.
The server archives only after the sealed result is durable in its immediate parent and the child can close without canceling work.
Persistent children retain their existing single-assignment completion behavior and stay open until explicitly archived.

## Target Architecture

`ev-protocol` owns journal transitions; `ev-session` owns completion, admission, recovery and retirement.
Reuse the existing Jev provider, decision budget, followers, coordination transport, tool cleanup and closed-session presentation.
No second workflow database or sidebar-only archive flag is introduced.

At the baseline, `delegation/task.rs::Task` freezes the first terminal turn; remote observation has a separate reader.
Passive coordination uses task evidence for capacity release, while background Jev audits skip child sessions.
Generic close can cancel/discard work, and generic archive can remove workspaces; neither is the automatic retirement policy.
Implementation must update these boundaries together; see the contract's source map.

## Invariants

1. New omission means task lifetime; missing historical metadata preserves persistent behavior.
1. Candidate completion never delivers a terminal result or releases assignment capacity.
1. At most two audit attempts and one correction survive retries, takeover and restart.
1. A sealed result is immutable; success classification and execution termination are distinct.
1. Archival preserves transcripts, blobs, findings and workspace files.
1. Human input/control wins over stale audits and retirement; no queued input is discarded to make close succeed.
1. Open descendants and unknown cleanup prevent automatic ancestor archival.
1. Capacity releases from terminal assignment evidence, not successful verification or conversation closure.
1. External effects remain uncertain until reconciled; no hidden replay or authorization expansion.

## Observability

Expose lifetime, assignment phase, completion classification/reason, audit/correction counts and retirement disposition.
Name the descendant/resource blocking retirement. Show unavailable auditing and transport uncertainty explicitly.
Retain failure/interruption results after archival; record audit provenance and bounded-evidence truncation.
Use existing events/diagnostics; do not journal polling heartbeats, credentials or duplicate full transcripts.

## APIs

Extend the native `subagent` contract with launch-only `lifetime: task | persistent`, defaulting new requests to task.
Add `action: archive` for a settled, immediately owned child; keep stop, wait and archive distinct.
Negotiate remote support before task-mode launch. A legacy server requires explicit persistent mode, not silent fallback.
Expose typed completion/retirement facts through existing session info, attention, protocol/client and transcript surfaces.
No general arbitrary-session archive tool or new public filesystem endpoint is required.

## Security

Verify exact parent/machine/call/input bindings and durable terminal evidence before retirement.
Use existing account admission and permission policy; client labels and transcript text are not authorization.
Synthetic correction remains server control, not trusted human intent in Jev evidence.
Jev cannot approve pushes, widen scope, repeat denied actions or bypass cancellation.
This adds lifecycle enforcement, not a sandbox against arbitrary same-account shell commands.

## UX

Closed children leave active listings; parent result links still open their archived transcripts.
Open readers become read-only without focus changes or forced scrolling.
Display checking/correcting separately from completed work and distinguish verified from merely finished.
Show persistent lifetime and pending/blocked archival with a reason and explicit retry action.
A live persistent descendant keeps its task-scoped ancestors visible; root sessions never close automatically.

## User Stories

### US-001: Finish a bounded child without active-session clutter

**Description:** As a delegating agent, I want completed task sessions archived automatically so that active sessions represent remaining work.

**Context:** Today a terminal delegated turn leaves its session open.

**Outcome:** The result remains reachable while the completed child leaves active listings.

**Scope:** Default task lifetime, durable parent result, non-destructive retirement and nested children.

**Out of Scope:** Deleting history, files or historical sessions.

**Dependencies:** T-001, T-002, T-003, T-004.

**Acceptance Criteria:**

- [ ] A new launch without lifetime retires after sealing, parent receipt and safe cleanup; neither result nor files disappear.
- [ ] An incomplete/interrupted child remains visibly unsuccessful after archival; a failed parent append prevents retirement.

**Verification:**

- [ ] Pass V-DEFAULT, V-RESULT, V-RETIRE and V-NESTED.

### US-002: Explicitly retain a persistent session

**Description:** As a delegating agent, I want to select a persistent child so that a long-lived conversation remains available.

**Context:** Some assignments represent ongoing lanes rather than disposable investigations.

**Outcome:** Persistence is deliberate and visible, without implying continuous model activity.

**Scope:** Explicit persistent launch, immediate-parent archive and unchanged human root control.

**Out of Scope:** Reassigning an existing child, detached ownership or automatic background work.

**Dependencies:** T-001, T-003, T-004.

**Acceptance Criteria:**

- [ ] Persistent and historical children stay open after their assignment ends; idle sessions may unload without closing.
- [ ] Running/non-owned children cannot be archived through the new action; roots are never auto-archived.

**Verification:**

- [ ] Pass V-DEFAULT, V-RETIRE, V-NESTED and V-UX.

### US-003: Verify completion without an indefinite continuation loop

**Description:** As a parent, I want a bounded independent check so that a child cannot silently stop short or keep retrying indefinitely.

**Context:** A first final answer is not proof that the delegated objective was achieved.

**Outcome:** One checked result, with honest completion classification and finite automatic continuation.

**Scope:** Original objective/evidence, Jev reuse, one authorized correction and immutable sealing.

**Out of Scope:** Self-reported completion as proof or inheriting the full goal loop.

**Dependencies:** T-001, T-002.

**Acceptance Criteria:**

- [ ] First-check verification uses one audit and no correction; unresolved second checks return a nonverified result.
- [ ] Disabled/unavailable Jev, budget exhaustion, cancellation and takeover cannot strand checking or reset limits.

**Verification:**

- [ ] Pass V-AUDIT, V-RESULT and V-RECOVERY with fake auditors and admission barriers.

### US-004: Preserve control and evidence across hosts and failures

**Description:** As an ev user, I want lifecycle decisions to survive races and restart so that retirement never loses my work.

**Context:** Local, remote and passive task readers currently have different completion paths.

**Outcome:** Consistent results, capacity accounting and recoverable archival across supported owners.

**Scope:** Remote negotiation, origin validation, human takeover, crash prefixes and cleanup uncertainty.

**Out of Scope:** Cross-server transactions or claiming live-platform proof from mocks.

**Dependencies:** T-001, T-002, T-003, T-005.

**Acceptance Criteria:**

- [ ] All three readers ignore candidates and agree on the sealed result; stale responses cannot close a taken-over session.
- [ ] Lost replies remain pending until reconciled; unsupported peers refuse task mode before launch.

**Verification:**

- [ ] Pass V-RESULT, V-RECOVERY, V-REMOTE and V-UX.

## Implementation Tasks

```mermaid
flowchart LR
  T001[T-001 Contracts] --> T002[T-002 Completion]
  T002 --> T003[T-003 Retirement]
  T003 --> T004[T-004 Surfaces]
  T004 --> T005[T-005 Verification]
```

### T-001: Define durable lifetime and assignment contracts

**Depends on:** None.

**Parallel group:** Wave 1; one checkout writer, independent read-only critique.

**Write scope:** Protocol events/fold/authority/wire tests and compatible launch/session metadata.

**Read scope:** Delegation/task, remote observation, coordination, forks and existing journal recovery.

**Handoff context:** Preserve historical omission; freeze sealed outcome, typed correction and attempt identities before runtime use.

**Acceptance Criteria:**

- [ ] Replay rejects over-budget/stale/rewritten completion; old logs and forks retain their documented behavior.

### T-002: Integrate bounded Jev checks and every result reader

**Depends on:** T-001.

**Parallel group:** Wave 2; one source/build writer.

**Write scope:** Session completion/admission/submit/interrupt/recovery, provider evidence, local/remote/passive readers and capacity tests.

**Read scope:** Goal auditor injection/budgets, approval forwarding, authoritative message projection and cancellation.

**Handoff context:** Do not publish the first candidate; correction approvals follow the actual current turn; takeover seals rather than silently dropping stale audits.

**Acceptance Criteria:**

- [ ] V-AUDIT/V-RESULT/V-RECOVERY pass with at most two audits/one correction and no early capacity release.

### T-003: Implement safe local and remote retirement

**Depends on:** T-002.

**Parallel group:** Wave 3; serial lifecycle/coordination writer.

**Write scope:** Owned-child archive, followers/recovery/unload/shutdown, remote capability/transport and lifecycle tests.

**Read scope:** Controller fences, resources, parent receipt, descendant closure and workspace/pod disposition.

**Handoff context:** Derive automatic obligations from durable facts; do not call generic cancel/discard/removal paths to satisfy archival.

**Acceptance Criteria:**

- [ ] V-RETIRE/V-NESTED/V-REMOTE pass; root close/unload cannot orphan unresolved cleanup or hide live descendants.

### T-004: Expose truthful lifecycle surfaces and instructions

**Depends on:** T-003.

**Parallel group:** Wave 4; serial protocol/client/CLI/viewer writer.

**Write scope:** Session info/attention, native schema/prompts, result rendering/listings, help and current-behavior docs.

**Read scope:** Archived readers, ancestry, parent results and transcript navigation.

**Handoff context:** Preserve the existing stable tool prefix, user root lifecycle and manual scrolling; no separate archive-state database.

**Acceptance Criteria:**

- [ ] V-UX passes; users can distinguish persistent, checking, nonverified completion and blocked retirement.

### T-005: Verify the integrated change and review independently

**Depends on:** T-001, T-002, T-003, T-004.

**Parallel group:** Wave 5; stable checkout review, one build owner.

**Write scope:** Remaining regression tests, documentation corrections and scoped review fixes.

**Read scope:** Exact candidate diff, all contract/verification cases and integration changes.

**Handoff context:** Preserve failing-before/passing-after evidence; rerun affected checks after integrating main; no personal services or live paid auditing by default.

**Acceptance Criteria:**

- [ ] Full applicable checks and independent code review pass or name material gaps; implementation/publication approvals remain separate.

## Open Questions

No blocking product decisions remain for this scope. The contract selects explicit unverified fallback when auditing is unavailable.
Reusable assignments, ownership detachment and retention/deletion policies require separate proposals.
Freeze the additive remote capability/event wire details in T-001; do not enable task-mode launch before the full contract is supported.

## Progress Tracking

- 2026-10-30: Created the PRD from source inspection and reviewed lifecycle/completion design. Implementation has not started.
