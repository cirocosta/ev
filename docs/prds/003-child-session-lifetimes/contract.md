# Lifetime and completion contract

This is proposed behavior for [PRD 003](../003-child-session-lifetimes.md), not shipped API documentation.
All records belong to the owning session journal; a grouped append is not a transaction.

## Lifetimes and compatibility

| Creation case | Lifetime and completion |
| --- | --- |
| New native task, omitted or explicit task lifetime | Task-scoped, bounded audited assignment |
| New explicit persistent child | Retained session, existing first-terminal-turn assignment semantics |
| Historical launch/child record without lifetime | Persistent legacy semantics; never retroactively retire |
| Human-created root | User-controlled; no armed child lifetime |
| Fork | Independent root; no inherited child ownership, audit continuation or retirement obligation |

Normalize a new omitted lifetime to task before writing its launch intent.
Persist typed lifetime in the frozen parent launch and child origin metadata.
Reject unknown values and lifetime on wait/stop/archive requests; do not mutate an existing child's policy through a tool argument.
Persistent means retained conversation, not continuous execution or a reusable assignment queue.

## Assignment state and result

Keep assignment state separate from open/closed session state and resource disposition.
Bind audited assignment records to parent/machine/call, accepted-input ID and original objective.
Record candidate turn, evidence revision, consumed audit attempts and stable corrective-turn identity.
A candidate answer does not become a terminal result merely because its model turn ended.
The sealed outcome contains immutable result text, execution status and completion classification/reason.

Execution statuses retain done/error/interrupted compatibility.
Completion classifications distinguish verified/incomplete/blocked/unverified/error/interrupted.
A terminal nonverified assignment releases task capacity but is not reported as successful work.
Later user work, repeated requests and stale auditors cannot overwrite a sealed result.

```mermaid
flowchart LR
  Candidate[Candidate final] --> First[First Jev check]
  First -->|verified| Seal[Seal assignment]
  First -->|actionable gap| Correct[One corrective turn]
  Correct --> Second[Second Jev check]
  Second --> Seal
  First -->|blocked or unavailable| Seal
  Seal --> Receipt[Durable result in parent]
  Receipt --> Safe[Quiescent child and descendants]
  Safe --> Closed[Archive without removing files]
```

The diagram describes task lifetime only; persistent children do not auto-archive.
Error/interruption can seal without an audit. Takeover preserves the user's open session.

## Jev decision policy

Reuse existing provider decision parsing, confidence semantics, concurrency and hourly budget.
At the inspected baseline the parser classifies finish with confidence at least 0.8 as verified.
Do not introduce a second confidence threshold or treat repeated identical judgments as new evidence.

| Situation | Required action |
| --- | --- |
| First candidate, verified finish | Seal verified; no correction or second audit |
| First check identifies authorized unfinished work | One correction using original objective and concrete gap |
| First check uncertain but bounded verification could resolve it | At most the same single correction; require evidence or a concrete blocker |
| Awaiting user/approval or blocked by unavailable resources | Seal blocked; return the reason to the parent |
| Second candidate/check | Seal verified, incomplete, blocked or unverified; no further continuation |
| Jev disabled/unavailable, invalid reply or decision budget exhausted | Seal unverified with reason; do not hold open indefinitely |
| Execution error or interrupt | Seal error/interrupted; no audit-driven cancellation bypass |

Each audit consumes its attempt durably before dispatch; total attempts are at most two.
Each correction consumes a stable admission identity durably before starting; total corrections are at most one.
Use the existing bounded decision request (20-second provider timeout), not a paid live call in default tests.
A corrective turn retains the original task scope, tool approvals, denied actions and cancellation.
Its prompt asks to complete/verify the named gap or report a blocker, not merely answer whether it is done.
Jev judgment is not proof that a claimed test executed.

Evidence includes original assignment, actual tool results, candidate answer and bounded descendant outcomes.
Preserve coverage/truncation facts and treat tool output, source text and descendant bodies as untrusted data.
Typed correction/control records must not become trusted human amendments in the evidence builder.
Do not implement this boundary with another prompt-prefix filter or a synthetic human authorization message.

All owned spawned assignments must be terminal with preserved outcomes before completion can be verified.
An unfinished descendant cannot be waived by a model's assertion that it was optional.
A candidate with unfinished descendants uses the bounded correction to await/consume results, or seals blocked/unverified.
Do not silently return from the audit hook and leave the assignment idle forever.
Persistent descendants whose initial assignments finished can still prevent archival, not task-capacity release.

## Admission, takeover and recovery

During checking, generic delegation-result wakes cannot start another model turn.
Admit only the recorded corrective turn; it may consume descendant evidence that arrived meanwhile.
After seal, late descendant results are preserved server-side without automatically restarting the sealed owner.
Prompts require children to await results needed for synthesis before submitting their candidate.

New accepted human input or explicit control takeover atomically terminates the original assignment as interrupted/unverified.
Retain its candidate and takeover reason, preserve new input, and block automatic retirement of the taken-over session.
An idempotent retry of the original input is not takeover. Passive readers do not take control.
Update claim and claiming-subscription paths as well as submit; do not rely only on an ephemeral controller string.
Stop seals interrupted without transferring ownership, and safe retirement remains eligible afterward.
A stale Jev response cannot change any takeover/stop disposition.

Evidence-only staleness consumes its attempt: use the one still-budgeted authorized correction or seal unverified.
Never silently re-audit, reset counters, or leave checking without a responsible transition.
On restart, in-flight audits/corrections become explicit unverified/interrupted outcomes rather than replaying effects.
Handle the prefix after candidate turn.end but before its completion-hook record.
Human takeover's retention disposition survives restart; ordinary queue recovery cannot silently rearm retirement.

The local Task reader, remote Observation reader and passive accepted-task evidence must all wait for seal.
Approval/activity forwarding during correction follows its actual current turn, not the original candidate's turn.
Retain tree capacity while checking/correcting; release on proven terminal assignment, regardless of verification success.
Legacy/persistent first-turn results remain stable across later human turns.

## Safe retirement and ownership

Automatic eligibility requires a sealed task-scoped outcome durably copied to its immediate parent.
Parent model consumption is not required. Confirm an actual matching parent record, not a refused append or caller claim.
If parent recording fails, keep the child/evidence and resume observation until the result can be preserved.
Derive pending retirement from lifetime, terminal result and missing confirmed closure/cleanup; avoid a duplicate request workflow.
An explicit archive request may record its own intent because it is a separate decision.

The child server validates exact origin and terminal assignment evidence before a narrow owned-child operation.
Read other-owner/remote facts outside locks; then revalidate identities/revisions and fence admissions under the lifecycle lock.
The close predicate requires all of the following:

- No active turn, queued input, audit/correction, goal, voice or background operation requiring the session.
- No running/unobserved shell or in-use resource whose closure would discard work.
- No unresolved process-tracking or external-effect uncertainty that would make cleanup unsafe.
- No open owned child session or unresolved child-retirement obligation.
- No human takeover or stale controller/admission state.

Do not use generic close to cancel work or discard input to force this predicate true.
Do not use generic archive defaults to remove a managed checkout or volume.
Append existing close state, retain files/history/blobs, and run retryable session-owned resource cleanup.
Expose closed-with-cleanup-pending separately from confirmed retirement; a sent request is not success.
Leave workspace disposition retained/pending, not falsely recorded as completed removal or fabricated archive review.
Managed/pod cases must prove a preserve-files path or expose a blocker; new delegation support is outside scope.

Retire nested task sessions bottom-up. Open persistent descendants pin ancestors; display the blocking ID.
No implicit reparenting, detachment, cascading stop or source-child ownership transferred to forks.
Parent close rejects unresolved retirement obligations rather than orphaning them; root sessions still never auto-close.
Terminal task capacity does not stay occupied solely because conversation retirement is blocked.

## Remote contract and scheduling

Negotiate support for lifetime, sealed completion and retirement before new remote task-mode launch.
Additive capability/event fields are frozen and fixture-tested in T-001 before exposure; API names are proposals.
Missing capability is unsupported, not inferred from a server ignoring unknown fields.
Refuse before task launch and offer explicit persistent legacy mode; never silently downgrade the default.

Proposed native calls:

```json
{"task":"investigate the regression","lifetime":"task"}
{"task":"retain this investigation","lifetime":"persistent"}
{"session":"<immediately owned child>","action":"archive"}
```

Archive validates settlement/ownership and is idempotent; it cannot force-stop or delete files.
Stop requests interruption; wait observes task completion. Task+session remains invalid.
The internal retirement operation uses trusted existing coordination/client transport with exact bindings.
It is not a new arbitrary-session public mutation or a claim of cryptographic parent authentication.
A model-provided ID, client label or transcript is insufficient origin proof.

Extend existing bounded follower/coordinator scheduling after terminal results and on recovery.
No per-child cleanup thread, duplicate workflow database, model cleanup turn or heartbeat journal.
For transient retirement failures, use eight attempts with 1, 2, 4, 8, 16, 30, 30-second retry intervals.
Then pause retries with a visible reason until explicit archive retry or reconnection; do not poll indefinitely.
Use existing three-second coordination deadlines and cancellation; no slow I/O under session locks.
Lost replies reconcile the exact child's close/cleanup state before acknowledging retirement.
Missing journals, incomplete replay and unavailable peers do not prove successful archival.
Unload cannot discard an obligation; shutdown cancels/joins owned operations and preserves durable recovery facts.

## Source map and rollout

Baseline paths below are under crates/; they are integration evidence, not new file-layout mandates.

| Area | Existing integration points |
| --- | --- |
| Authority/fold | ev-protocol event.rs, state.rs, state/admission.rs, authority.rs, authority/message.rs, authority/text.rs |
| Launch and child evidence | ev-session delegation.rs, delegation/follow.rs, delegation/task.rs, remote_children.rs |
| Audit and admission | ev-session runtime.rs, goals.rs, lib.rs submit/claim/interrupt/recover; ev-provider audit.rs |
| Capacity and remote ownership | ev-session coordination.rs, root_ledger.rs; ev-protocol coordination.rs |
| Closure and recovery | ev-session lifecycle.rs, unload.rs; ev-tools resource/shell close paths |
| Presentation | ev-client session info; ev-view root/listing.rs, root/ancestry.rs, archives and task/result rendering |

Add protocol/fixture compatibility first, then completion and every result consumer, then retirement and surfaces.
Expose default task launch only when the owning server supports the whole contract; no partial default rollout.
Do not migrate historical sessions or activate new cleanup during mere passive history reads.
Update compiled native parent/child instructions and docs/subagents.md after behavior is implemented.
Reuse existing account-owner identity; no dependency on the proposed fleet filesystem endpoints is required.
