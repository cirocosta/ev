# Child-session lifetimes: implementation tasks

These tasks implement [Child-session lifetimes][parent] and are proposed, not
shipped. Read the parent product requirements document (PRD) first for the
lifetime policy and completion model. [Contract](contract.md) defines the
required behavior; [Verification](verification.md) defines acceptance cases.

A *wave* is one serial implementation stage. Use one checkout writer per wave;
a separate reviewer may inspect stable files read-only. Keep builds under one
writer's control. Each task hands its durable contracts and remaining blockers
to the next wave.

## T-001: Define durable lifetime and assignment contracts

**Description:** Define journal records and launch metadata before runtime use.

**Context:** `DelegationChange` in
[event.rs](../../../crates/ev-protocol/src/event.rs) records child task changes.
Extend protocol events, their authoritative fold (applying events to build
state), and launch metadata together so every reader agrees on completion.

**Outcome:** Typed lifetime, sealed outcomes, correction identities, and audit
attempt identities survive recovery without changing existing child semantics.

**Scope:** Wave 1. Protocol events, authoritative state transitions, wire tests,
and compatible launch and session metadata. Inspect delegation readers, remote
observation, coordination, forks, and journal recovery.

**Out of scope:** Runtime activation of the task-scoped default.

**Dependencies:** None.

**Acceptance criteria:**

- [ ] Resolve omitted new lifetime to task-scoped before journaling launch
  intent. Existing records without lifetime metadata remain persistent.
- [ ] Fix additive remote capability and event fields in compatibility fixtures
  before exposure. Unsupported peers cannot silently accept task-scoped work.
- [ ] Define immutable sealed outcomes and typed correction and audit identities
  before runtime integration.
- [ ] Applying stored events rejects over-budget attempts, stale completion,
  and rewritten seals. Existing journals and independent forks retain their
  defined behavior.

**Verification:** Cover protocol transitions and wire compatibility, including
[V-DEFAULT](verification.md) and durable-prefix cases in
[V-RECOVERY](verification.md).

## T-002: Integrate bounded audits and every result reader

**Description:** Gate task-scoped completion through Jev, ev's judge, with at
most two audits and one corrective model turn.

**Context:** `Task` in
[task.rs](../../../crates/ev-session/src/delegation/task.rs) freezes the
accepted task's first terminal turn. `Observation` in
[remote_children.rs](../../../crates/ev-session/src/remote_children.rs) reads
remote task completion separately; passive coordination derives evidence in
[coordination.rs](../../../crates/ev-session/src/coordination.rs). All three
readers must wait for the task-scoped assignment's seal.

**Outcome:** One terminal result reaches the parent; candidates retain capacity
and never appear as completed assignments.

**Scope:** Wave 2. Completion, admission, submission, interruption, recovery,
audit evidence, local and remote readers, passive evidence, and capacity tests.
Reuse goal-auditor injection and budgets from
[goals.rs](../../../crates/ev-session/src/goals.rs), provider evidence,
approval forwarding, message projection, and cancellation.

**Out of scope:** Session retirement and unbounded goal continuation.

**Dependencies:** [T-001](tasks.md).

**Acceptance criteria:**

- [ ] Consume audit attempts and the stable correction identity durably before
  dispatch or admission. Retries and restart never reset the ceilings.
- [ ] Ignore candidates in all result readers and retain assignment capacity
  through checking and correction.
- [ ] Forward correction approvals and activity using its actual current turn,
  not the candidate's turn.
- [ ] Takeover seals the original assignment instead of silently dropping stale
  audits. New human work survives and prevents automatic retirement.
- [ ] Distinguish verified results from every nonverified classification and
  preserve unsuccessful results for the parent.

**Verification:** Pass [V-AUDIT](verification.md),
[V-RESULT](verification.md), and V-RECOVERY with fake auditors and deterministic
admission barriers. Assert at most two audits, one correction, and no early
capacity release.

## T-003: Implement safe local and remote retirement

**Description:** Archive settled task-scoped children without deleting files
or canceling work to make them eligible.

**Context:** Generic closure and workspace removal in
[lifecycle.rs](../../../crates/ev-session/src/lifecycle.rs) do not implement the
retirement predicate. Followers in
[follow.rs](../../../crates/ev-session/src/delegation/follow.rs) already launch
and observe local children; extend existing scheduling for retirement.

**Outcome:** Retirement follows durable parent receipt and safe cleanup, with
explicit blockers and recoverable uncertainty.

**Scope:** Wave 3. Immediate-parent archive, followers, recovery, unloading,
shutdown, remote capabilities, transport, and lifecycle tests. Inspect control
and admission fences, resources, parent receipt, descendants, and workspace
and pod disposition.

**Out of scope:** Force-stopping children, deleting files, detachment, or new
pod delegation support.

**Dependencies:** [T-002](tasks.md).

**Acceptance criteria:**

- [ ] Derive automatic retirement obligations from durable lifetime and result
  facts. Require an exact matching parent result before retirement.
- [ ] Do not use generic cancellation, input discard, or workspace removal to
  satisfy archival conditions.
- [ ] Retire task-scoped descendants bottom-up. Open persistent descendants
  block ancestor retirement and expose their IDs.
- [ ] Lost replies reconcile the exact child's archival and cleanup state.
  Pending cleanup remains distinct from confirmed retirement.
- [ ] Parent archival, unloading, and shutdown cannot orphan unresolved cleanup
  or hide live descendants. Roots never archive automatically.

**Verification:** Pass [V-RETIRE](verification.md),
[V-NESTED](verification.md), and [V-REMOTE](verification.md), including the
bounded retry schedule, preserved workspace bytes, and cleanup failures.

## T-004: Expose truthful lifecycle surfaces and instructions

**Description:** Present lifetime, completion, and retirement as separate facts.

**Context:** Archived journals remain readable. Checking and correcting need to
remain distinct from terminal completion, and a terminal result need not be
verified or eligible for retirement.

**Outcome:** Users and parent sessions can distinguish persistent children,
checking, nonverified completion, and blocked retirement.

**Scope:** Wave 4. Session info and attention, native tool schema and prompts,
client types, command-line help, viewer results and listings, and
current-behavior documentation. Inspect archived readers, ancestry, parent
results, and journal navigation.

**Out of scope:** A separate archive-state database or changes to root control.

**Dependencies:** [T-003](tasks.md).

**Acceptance criteria:**

- [ ] Keep the existing stable tool prefix and root lifecycle rules.
- [ ] Show lifetime, audit and correction counts, completion classification,
  retirement disposition, and any blocking descendant or resource.
- [ ] Keep archived results reachable through the parent. Preserve reader focus,
  selection, disclosure, and manual scroll position.
- [ ] Instructions require children to await results needed for synthesis before
  their candidate answer; do not delegate cleanup policy to another model.

**Verification:** Pass [V-UX](verification.md) for local and remote surfaces.

## T-005: Verify integration and review independently

**Description:** Verify the complete candidate change against every contract
and acceptance case with an independent reviewer.

**Context:** Unit and loopback tests can establish lifecycle behavior without
personal services or paid auditing. They do not prove live remote or native
viewer behavior.

**Outcome:** Applicable gates pass, review findings are resolved, and material
verification gaps remain explicit.

**Scope:** Wave 5. Stable candidate diff, regression tests, documentation
corrections, integration changes, and scoped review fixes. Keep one build owner.

**Out of scope:** Personal services, paid live Jev calls in default tests, and
claims of live-platform verification from mocks.

**Dependencies:** T-001, T-002, T-003, and [T-004](tasks.md).

**Acceptance criteria:**

- [ ] Preserve failing-before and passing-after evidence for regression fixes.
- [ ] Run all acceptance cases and applicable gates, including `make check`,
  `make test`, `make test-install`, `make view-test`, and `make docs-check`.
- [ ] Obtain an independent review of the stable final diff and resolve its
  findings. Renew affected evidence after integration changes.
- [ ] Report skipped, ignored, live, and platform-specific checks separately;
  name environment blockers instead of claiming unsupported verification.

**Verification:** Use [Verification](verification.md) as the acceptance oracle.
Retain per-test output and runner exit status.

[parent]: ../003-child-session-lifetimes.md
