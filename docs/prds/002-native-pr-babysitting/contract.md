# Native PR babysitting: detailed contract

This is a normative companion to the [PRD](../002-native-pr-babysitting.md), not a description of shipped behavior.
All code paths/types below are proposed. T-001 freezes wire schemas and proves GitHub mappings before dependent implementation.

## Architecture

```mermaid
flowchart LR
  GH[GitHub via gh] --> Observer[Shared read-only observer]
  Observer --> Owner[Session owner and durable fold]
  Human[Human controls] --> Owner
  Owner --> Root[Native root and compiled policy]
  Root --> Reviewer[Bound independent reviewer]
  Reviewer --> Owner
  Root --> Publish[Exact-approved publication]
  Publish --> GH
  Owner --> Clients[CLI and viewer projections]
```

## Enrollment, roles and controls

- One non-pod native root session owns one watch and one normalized GitHub.com PR identity.
- Reject child enrollment, hosted Claude, pods, invalid URLs and Goal/Plan conflicts in either activation order, including resumes.
- Validate resolved runtime at start, resume, runtime changes and automatic admission; a later incompatibility pauses the watch.
- Validate noninteractive `gh` availability/authenticated viewer and checkout binding before accepting enrollment.
- Checkout repository must match the PR's known base/head repository identity; local HEAD must match captured PR head.
- Require clean initial review/repair baseline and available captured comparison commits. Missing commits require explicit user/agent action under existing permissions.
- Never silently fetch, switch, stash, reset, clean or allocate another checkout. Preserve existing commits, edits and staging.
- User controls start/pause/resume/stop; model controls only review request, repair registration and checkpoints.
- Start/resume/control acceptance is distinct from work completion; request retries must not create a second watch or reset counters.
- Pause preserves pending evidence and lets an active turn finish, but prevents further native writes, review starts and automatic admission.
- Stop finishes monitoring without undoing dispatched effects. Interrupt pauses even an idle watch and interrupts active work.
- Client detachment does not stop monitoring. Session close/archive ends it; a fork never inherits an armed watch or open mutation authority.
- Closed/merged PR observations finish watching with the terminal reason, not a fabricated ready verdict; this feature never merges.
- Ordinary human input has priority and leaves the watch intact. A turn may deliver pending evidence once without a duplicate automatic turn.
- Budgets survive resume and pushes. Exhaustion pauses with counters/reason; a new watch requires explicit human enrollment, never model self-rearming.

## Native tools and compiled policy

| Tool | Operations | Authority |
| --- | --- | --- |
| `github_pr` | Context, captured-run diagnostics, bounded evidence-section read | Enrolled root or bound reviewer |
| `github_publish` | Prepare, submit, reconcile COMMENT review/review-comment reply/resolve-thread | Enrolled root only |
| `babysit` | Bound review request, repair registration, waiting/blocked/ready checkpoint | Enrolled root only |

Ordinary sessions receive no workflow tools/prompts. Paused roots retain read/reconcile only; finished roots with unresolved uncertainty retain reconciliation only.
Validate role/control/generation at dispatch, not merely schema exposure. Explicitly reject codemode nesting; do not implement a pod worker route.
Keep the stable existing tool prefix and append workflow specs; do not rebuild schemas for every poll/health transition.

Compile `babysit.md`, `pr-review.md` and `pr-repair.md` using the existing `include_str!` prompt mechanism.
Select policy from durable role/watch state, capture versioned instructions and reinject after compaction.
Root receives orchestration/repair policy; reviewer receives a self-contained exact-base/head review task and review policy.
Keep repository instructions and approval policy authoritative; embedded workflow policy never grants effects.
Stop activating workflow policy after finish/fork; retain historical instructions as evidence, not active authority.
Reviewer tests/inspection must not overlap a root writer or interfere with shared build output.
The session owner controls only watch-bound reviewers through existing delegation; unrelated children are unaffected.

| Transition | Bound reviewer and checkout ownership |
| --- | --- |
| Pause or blocked checkpoint | Allow in-flight review to finish; retain findings without automatic admission |
| Stop, interrupt, close/archive or terminal PR | Request cancellation; retain findings/status until termination is known |
| Restart | Pause and reconcile existing delegation; never launch a replacement while its execution is unresolved |
| Ready | Require completed matching review and no outstanding reviewer |

The existing delegation owner/follower retains handle cleanup. Cancellation acceptance is not termination.
Root writing/shared-target tests may resume only after reviewer completion or confirmed termination; unknown state stays blocked with a reason.

## Evidence collection and coverage

- Invoke `gh` directly with generated argv, JSON stdin and explicit cwd/environment; never build shell scripts or accept arbitrary API endpoints/GraphQL.
- Disable prompts/browser launching. Own timeout, cancellation, process-group termination/reaping and bounded stdout/stderr draining.
- Preserve large numeric IDs exactly and opaque GraphQL IDs as strings; redact secrets from errors.
- Proposed boundary types: PR identity, covered evidence, PR context, run identity/diagnostics, prepared publication and explicit mutation outcomes.
- Every evidence section includes complete/truncated/unavailable/failed, bounds, collection window and diagnostics.
- Read base/head SHAs, base ref and change counts before collection; reread code identity afterward. Movement or failed final read rejects the context.
- GitHub checks/reviews remain mutable during collection; do not claim an atomic remote snapshot.
- Paginate files, reviews, conversation comments, threads and comments within each thread; compare unique file count with PR metadata.
- Retain author, IDs, body/edit revision, reply parent, URLs, coordinates, outdated/resolved state and relevant timestamps.
- Bound every pagination chain/output. Clipped JSON is incomplete, never successful parsed evidence; missing pages/bytes block complete coverage.
- Track feedback identity plus revision/body. Outdated unresolved feedback needs triage; edited comments may be new work.
- Collect check runs and legacy statuses. A green rollup does not prove that every required job reported.
- Verify `statusCheckRollup` context `isRequired(pullRequestNumber:)`, applied branch rules and accessible classic protection against supported GitHub response fixtures.
- Proposed applied-rules endpoint: `GET /repos/{owner}/{repo}/rules/branches/{branch}`; encode branch names, handle ambiguous/inaccessible requirements as unknown.
- Read `mergeStateStatus` and `reviewDecision`; classify unknown states conservatively and preserve required approval/CODEOWNERS/conversation-resolution rules.
- Pin diagnostics to repository, run ID, head and attempt. Verify before collecting that attempt's jobs/logs; preserve unavailable/clipped/invalid-UTF-8 diagnostics.
- Collect full context initially, after base/head changes, before repair/publication and at ready. Quiet sweeps read status/feedback, not diff/log/checkout content.
- Reuse private immutable blob byte storage/lifecycle for evidence; factor raw bytes out of the image-only attachment path without broadening public image uploads.
- Journal hashes/identity/coverage, not a second artifact workflow database. Corrupt/missing/expired evidence fails closed; new collection is explicit.
- T-001 freezes finite page/byte/retention/queue limits; limit exhaustion is an observable incomplete result, not an unbounded retry.

## Observer and durable delivery

One lazy Manager-owned observer schedules watches with watch-local environment/authenticated viewer and at most two concurrent `gh` processes.
No per-watch thread, cross-session cache/credential registry, shared observation log or generic subscription framework.
On-demand evidence requests outrank new polls; bound queues and prove fairness. The observer can read only, never publish.

Poll head/base, terminal state, check transitions, feedback revisions and mergeability every scheduled sweep.
Intermediate states between polls may be missed; observations are not an exhaustive GitHub push-event stream.
Initial work explicitly handles historical feedback. Coalesce one pending item per watch without losing unhandled revisions or mixing stale comparisons.
Suppress wakeups only for exact recorded publications: target, remote ID and body revision; retain them as evidence.
Same-viewer human/unknown comments and edited bodies remain feedback; attribution tags alone never prove authorship.
Unchanged reads make no model call, full-context collection or journal heartbeat. Persist only meaningful health changes; last-checked may be live status.
Honor rate-limit reset/retry signals. Authentication loss pauses; eight consecutive other failed reads pause; success resets that failure counter.

Durable state includes control, watch ID/generation/target/objective, accepted observation, pending/in-flight work, review binding, budgets and checkpoint evidence.
Waiting/queued/working/awaiting-review/degraded display state derives from those facts, not a second authority.
One accepted-observation record updates baseline and pending work together. Never advance a cursor in a record that can survive without its pending work.
One automatic `turn.start` carries work/cause/watch/generation, transfers pending to in-flight and charges the root-turn budget atomically in the fold.
The delivery message references that work. Human delivery does not cause a duplicate automatic admission; missing delivery is not acknowledgment.
Every automatic root continuation, including reviewer completion, consumes the same eight-turn budget. Child usage remains subject to existing tree limits.
One idempotent repair-registration record binds watch/generation/context and charges one of three repair rounds before edits.

Use existing delegation with a server-set role/watch/generation/base/head binding in the same durable intent.
Delegation intent is an awaiting-review checkpoint; root may end its turn while awaiting the child.
Reviewer findings feed watch-owned pending work, never generic unconditional delegation wake/steering.
Early and late completion obey pause/generation/base/head checks, user priority and root budget; stale findings stay visible but cannot satisfy review.
Either SHA changing invalidates completion, including a base-only change with identical head. Failed/interrupted reviewer work never counts as a pass.
A workflow turn ending without a durable waiting/blocked/ready or awaiting-review checkpoint pauses with unhandled evidence intact.
Checkpoints acknowledge only the work they explicitly cover; new pending revisions remain pending. Blocked pauses; waiting keeps observation; ready finishes after validation.

Recovery must cover each whole-record journal prefix; `append_group` is not a transaction:

| Durable prefix | Recovery |
| --- | --- |
| Observation without turn | Keep pending |
| Start without delivery message | Keep interrupted in-flight cause and charge; pause |
| Delivery without checkpoint | Keep unhandled evidence; pause |
| Completed checkpoint | Acknowledge only matching work; retain newer pending deltas |
| Approved publication intent without outcome | Mark unknown; reconcile, never replay |

Restart pauses before automatic admission, reconciles open turns and retains watch evidence independently of ordinary queue discard.
Explicit resume rereads current PR and reconciles uncertain mutations before rearming; it does not reset budgets.
Recheck generation/control under lock after asynchronous reads and before dispatch; stop/pause wins over stale observations and late checkpoints.
Active watches stay resident under settled/unload checks. Shutdown stops admissions, cancels/reaps `gh`, joins observer, then tears down followers/sessions/journals.
No exactly-once model/tool-effects guarantee is claimed.

## Readiness and checkout boundaries

Ready is a dated base/head-bound handoff, never a permanent guarantee or merge authorization.
Require a matching independent completed review, fresh complete context, clean exact-head checkout, satisfied requirements/reviews and no unresolved in-scope feedback or mutation uncertainty.
BEHIND/DIRTY/BLOCKED/UNKNOWN merge state, missing required jobs, pending relevant work, required approvals or inaccessible policy block readiness.
An ev review is not a GitHub approval. Relevant optional pending jobs may retain waiting; no inferred success for missing jobs.
Code changes require repair registration and invalidate prior comparison review once the comparison changes.
Dirty work is labeled uncommitted work, never captured-head proof. Preserve user edits and request resolution rather than silently resetting.
Commits/pushes use existing tools and permissions; preserve `git ci`, assistance trailers and separate push confirmation. Enrollment grants none of those effects.

## Exact publication and uncertainty

1. Capture author provenance from the actual native assistant response/tool origin: harness, resolved model, known explicit effort, request/turn.
2. Omit unavailable components; configured/automatic effort is not evidence. Old histories without provenance remain readable.
3. Root authors the final body; substantial reviewer contributions use separately recorded contributor identities, never model strings supplied in prose.
4. Freeze common target/kind/base/head/provenance/operation ID and kind-specific fields in private persisted evidence.
5. COMMENT reviews/replies freeze body/reply parent; add identity prefix and `<!-- ev-op:<operation-id> -->` before preview/hash. The marker is a lookup hint, not authentication.
   Resolution freezes thread identity and desired resolved state; provenance stays local and appears in approval. Never create a synthetic comment.
6. Submit accepts only prepared ID and expected digest. Forced approval shows complete final bytes/request and digest, including in full-access.
7. Hold/verify frozen bytes throughout approval; never reload mutable content after the existing bool approval decision.
8. Revalidate current control/generation and remote code/target preconditions after approval; drift needs fresh evidence/preparation/consent.
9. Append durable intent after approval, before starting `gh`; failed append makes zero remote mutation calls.
10. Read back content or desired thread state. Report not-attempted/rejected/unknown/known-ID-verification-failed/verified distinctly.

This preflight is not atomic GitHub compare-and-swap. Cancellation after dispatch may leave an uncertain external effect.
For lost creation response, prefer known-ID lookup; otherwise reconcile target, reply parent, authenticated author, operation marker, intent-time window and exact body.
Only documented newline normalization is allowed; require unique consistent evidence. Pagination gaps, duplicates or conflicting matches remain unknown.
No automatic creation POST retries. Re-read that exact thread to reconcile resolution; desired resolved state does not authorize another thread.
A newly confirmed request after uncertainty still requires fresh validated preconditions; never silently replay an old approved intent.
Denied publication cannot be bypassed through shell or another tool. Native-tool dispatch enforces native roles/approval; arbitrary shell remains a policy boundary, not an OS security sandbox.

## Controls, compatibility and rollout

Proposed user resource: `/v1/sessions/{id}/babysit`, typed in `ev-protocol`, transported by `ev-client`.
T-001 freezes HTTP method/body schemas, request identity/digest behavior, generation conflicts and stable error reasons before handlers.
Start retries with the same identity/payload return the same enrollment; changed reuse conflicts. Resume/stop retries never reset budgets or create work twice.
Expose capability/runtime availability to CLI/viewer. Unsupported servers fail clearly; no recognized command is silently converted to model prompt text.
Native terminal/viewer forms: `/babysit <URL> [objective]`, `/babysit status`, `/babysit pause`, `/babysit resume`, `/babysit stop`.
Ordinary `/goal` and Plan behavior is unchanged outside enrollment; conflicting activation fails in both directions.
Use additive protocol fields/events with defaults for old logs; test replay/compaction/fork and unsupported clients explicitly.
Land internals behind unavailable enrollment until lifecycle, authorization and deterministic integration gates pass; then expose supported native runtimes only.
No migration arms watches automatically. Keep current-behavior guides/routes separate from this proposed PRD until implementation exists.

## Verification matrix

| ID | Observable gate |
| --- | --- |
| V-STATE | Every journal prefix, old-log replay, checkpoint acknowledgment, repair idempotency, budget exhaustion, generation races, restart/fork/close |
| V-EVIDENCE | Nested pagination/edited feedback, big IDs, missing requirements, base/head movement, dirty/wrong checkout, pinned run attempt, clipping/cancellation, corrupt blobs |
| V-PUBLISH | Exact/denied/full-access approval, changed bytes/parent/head/base, failed intent append, lost response, unique/duplicate matches, failed readback, role/codemode denial; resolution without synthetic comment |
| V-WORKFLOW | Fake-provider independent review -> repair -> new-comparison review -> wait -> ready; no agi/PR skills; early/late/stale/failed child completion, reviewer cancellation/checkout exclusion and compaction |
| V-OBSERVER | Fake-clock zero quiet model calls/heartbeat, bounded fair queues, per-watch auth, receipt-only suppression, backoff/auth loss, user priority, unload/shutdown/reaping |
| V-SURFACES | Typed API/client/CLI and loopback owner routing; runtime/Goal/Plan conflicts; old-server refusal; disclosure/scroll/idle UI fixtures and isolated native inspection |
| V-INTEGRATION | Independent exact-revision implementation review, no missing safety findings, complete workspace/four-viewer coverage and documented platform gaps |

Default checks use fake `gh`, fake providers, barriers and private temporary state; no personal credentials or paid services.
Tests retain per-test output and runner status. On this Mac use `TMPDIR=/private/tmp` for nested socket fixtures.
Focused commands: `cargo test -p ev-protocol -- --nocapture`, `cargo test -p ev-session -- --nocapture`, then affected tool/client/server/CLI packages.
Final checks: `cargo fmt --all --check`, `make check-modules`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `make docs-check`, `make test-install`.
Run `TMPDIR=/private/tmp cargo test --workspace -- --nocapture` and all four viewer packages, not only `ev-view` or a short suite.
Recheck workspace runtime-shader configuration; `ev-view` is binary-only. Report skipped/unsupported tests and known APFS fixture failures separately.
Private UI checks isolate HOME/EV_STATE/EV_HOME/CODEX_HOME/XDG and use fake services; no personal installation/state replacement.
Live GitHub reads or disposable-PR writes require separate scope. Compilation/mocks do not prove live GitHub or another platform's behavior.
