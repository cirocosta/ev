# Verification matrix

These are acceptance oracles for [PRD 003](../003-child-session-lifetimes.md), not executed feature checks.
Use fake providers/auditors, private session stores, deterministic barriers and local loopback transport.
No default test needs personal credentials, paid Jev requests, live session archival or workspace cleanup.

## V-DEFAULT: Lifetime and compatibility

- Omitted and explicit task launch persist the resolved lifetime in both origins and use audited completion.
- Explicit persistent children stay open after their initial assignment; no goal loop is implicitly installed.
- Historical missing lifetime retains legacy first-terminal-turn semantics and is never auto-archived.
- Unknown lifetime and lifetime on wait/stop/archive fail before a launch or policy change.
- Human roots never auto-close. Forks have no inherited child/audit/retirement authority.
- Retained idle sessions can unload without pretending they were archived or lost history.

## V-AUDIT: Bounded independent completion

| Case | Oracle |
| --- | --- |
| First candidate verified | One Jev invocation, zero correction, one sealed verified outcome |
| First gap corrected and verified | Two Jev invocations, one correction, corrected frozen result |
| Second check not verified | Explicit incomplete/blocked/unverified result; no third audit or model turn |
| First check awaiting user/approval | Blocked result; no permission inference or autonomous retry |
| Recoverable uncertainty | At most one evidence-producing correction, not a yes-only self-report |
| Jev disabled/unavailable/malformed/out of budget | Explicit unverified outcome; no permanent checking state |
| Execution error/interrupt | Terminal error/interrupted without an auditor-driven continuation |
| Pending descendant work | Cannot seal verified; correction awaits results or seals nonverified |
| Clipped evidence | Coverage fact retained; no claim that bounded judgment proves absent checks ran |

Assert durable attempt consumption before each call/admission, including failed calls and storage refusals.
Assert original intent/authorization, actual tool evidence, typed synthetic-control exclusion and existing parser semantics.
Exercise audit panic/cancellation, concurrent budget claims, stale candidates and unknown outcome classifications.

## V-RESULT: One completion boundary

Replay identical histories through local Task, remote Observation and passive coordination.
A candidate has no terminal assignment outcome and does not release the reservation.
The explicit seal produces the same text, status and completion classification in every reader.
Correction approvals/activity use its actual turn and propagate without exposing another client's approval.
Later human turns and duplicate requests cannot rewrite the result.
The parent receives nonverified/failure classification, not a misleading success-only done badge.

Block a grandchild immediately before/after candidate, checking, correction and seal.
Generic wakes cannot bypass audit/correction limits. Post-seal results persist without restarting the model.
Release only the sealed assignment's capacity; active descendants retain their own reservations.

## V-RETIRE: Results and files survive

- After the child seals, block/fail the parent outcome append: no retirement until a matching record is durable.
- Confirm parent-recorded result suffices even when the parent model is idle or paused.
- Default task retires without an extra model turn, moving to archives with its result link intact.
- Persistent/legacy children remain open; explicit immediate-parent archive succeeds only when settled.
- Non-owned, running, wrong-origin and stale requests fail; stop/wait do not claim archival.
- Barrier-race closure with accepted input, controller takeover, a running shell, pending output and in-use resources.
- Assert no cancel/discard was used to make close succeed; unknown process tracking remains a blocker.
- Snapshot all fixture workspace bytes, evidence and journals before/after archival; require preservation.
- Lose the response after close, fail resource cleanup and retry: reconcile exact state without duplicate destructive effects.
- Closed-with-pending cleanup stays distinguishable from confirmed retirement.

## V-NESTED: Transitive retention

Exercise task child/task grandchild, task child/persistent grandchild and persistent child/task grandchild.
Task descendants retire bottom-up after outcomes are preserved.
A persistent descendant remains discoverable and names the reason every auto-retiring ancestor stays open.
A terminal task whose conversation is pinned no longer occupies an active-assignment slot.
Closing a parent cannot orphan unresolved retirement; no implicit detach/reparent/cascade occurs.
Test active-list, archives and ancestry together, not only the task-status predicate.

## V-RECOVERY: Every durable prefix

Restart after candidate end, audit attempt, audit reply, correction admission/start/end,
assignment seal, parent outcome, child close and retirement disposition.
Include storage full/refused appends and partial grouped writes, not only clean shutdown.
No prefix loses the result, repeats uncertain tool effects or resets audit/correction budgets.
A crash during checking/correction terminates honestly rather than replaying the model turn.

During a blocked audit, submit new human input or claim control through each claiming path.
The original assignment seals interrupted/unverified and releases its slot; new work remains and the session stays open.
Original-input retries and passive reads do not count as takeover.
Stop without an active turn terminates checking; late audit results cannot overwrite either disposition.
Evidence-only invalidation cannot strand checking or silently start a third audit.
Exercise unload, parent close, cancellation and shutdown while retirement is pending.

## V-REMOTE: Negotiation and uncertainty

Use upgraded/legacy loopback servers, unavailable peers and mismatched origin bindings.
Unsupported task mode refuses before launch; explicit persistent compatibility remains available.
Include create/submit lost responses, partial replay, interruption during audit with empty current-turn ID,
retirement lost response, restart on either side and an absent journal.
Confirm none of those responses blindly re-submit the original task or report an unconfirmed archive.

Drive the retry clock through eight attempts and pause; explicit retry/reconnection rechecks current facts.
A missing capability, timeout, generic closed error or incomplete page is not settlement proof.
Remote task evidence and capacity release must match local outcomes for every completion classification.

## V-UX: Truthful presentation

Show task/persistent lifetime, checking/correcting, verified versus nonverified completion, and pending/blocked retirement.
Archived children leave active lists but remain readable through parent result links and archive navigation.
An open reader becomes read-only without losing focus, selection, disclosure or manual scroll position.
Expose blocker IDs, unavailable auditing, stopped retries and cleanup uncertainty locally and remotely.
Compiled prompts/help describe server policy and the wait-before-final requirement, not a cleanup checklist for another agent.

## Integrated gates and evidence

Run regression tests with per-test output and retain runner exit status.
Relevant package checks precede the final workspace and all-four-viewer gate.

```sh
TMPDIR=/private/tmp cargo test -p ev-protocol -p ev-provider -p ev-session -p ev-client -p ev-server -- --nocapture
cargo test -p ev-cli -- --nocapture
make test-install
TMPDIR=/private/tmp cargo test --workspace -- --nocapture
cargo test -p ev-view -p ev-view-ui -p ev-view-editor -p ev-view-document -- --nocapture
cargo fmt --all --check
make check-modules
cargo clippy --workspace --all-targets --all-features -- -D warnings
make docs-check
```

Recheck prerequisites/features and serialize checkout/build ownership before execution.
The inspected workspace enables runtime shaders; ev-view is binary-only, so do not guess a --lib target.
Report ignored/live/platform checks separately. APFS invalid-name fixture failures require explicit reporting.
A process-group test stalled in an earlier batch; reproduce before calling it pre-existing, fixed or passing.
Local mock/loopback passes do not prove live remote, Linux or installed UI behavior.
Pin independent review to the final diff/revision and renew affected evidence after main integration.
Implementation tests, commits, pushes and publication are not part of writing this PRD.
