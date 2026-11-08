# Native PR babysitting: contract

This contract for the [Native PR babysitting](../002-native-pr-babysitting.md)
product requirements document (PRD) is proposed, not shipped. The ev server
(`ev serve`) watches an existing GitHub pull request (PR) and calls the model
only for review, repair, or new feedback. Read the parent PRD first.

Existing mechanisms include `Manager` (session ownership) and `append_group`
(one write and sync per step to a journal, a session's durable, append-only
record) in [ev-session/src/lib.rs](../../../crates/ev-session/src/lib.rs),
`include_str!` in [prompts.rs](../../../crates/ev-session/src/prompts.rs),
image blobs in [blobs.rs](../../../crates/ev-session/src/blobs.rs),
types in [ev-protocol/src/lib.rs](../../../crates/ev-protocol/src/lib.rs), and
transport in [ev-client/src/lib.rs](../../../crates/ev-client/src/lib.rs).
T-001 in [Implementation tasks](tasks.md) freezes schemas and GitHub mappings.

## Architecture

The observer, a server-owned poller, uses `gh`, the GitHub command-line client.
Quiet polls find no change and call no model. The server journals changes before
admission (starting an automatic turn); a fold applies events to form state.

## Enrollment, roles, and controls

A watch has a generation counter and binds a native root session to one
normalized GitHub.com PR. Asynchronous work records its starting generation;
the server rejects work from older generations at dispatch. A root has no
parent; its reviewer is a child ([Subagents](../../subagents.md)). Native turns
run in ev's tool loop ([Session tools](../../tools.md)), from input to final
reply. Watch control state (armed, paused, stopped, or finished) differs from
which client controls the session. Validated ready finishes a watch; PR closure
or merge finishes it with a terminal reason, not ready. T-001 sets transitions
and retry rules.

- Reject child sessions, invalid URLs, and hosted-runtime sessions, whose
  connections use the `claude` adapter so Claude Code runs each turn
  ([Tool availability](../../tools.md#tool-availability)). Reject pod sessions,
  whose core tools run in a separate environment ([Pods](../../remote.md#pods)).
  Refuse a watch during `/goal` (an objective that Jev, ev's judge, must verify)
  or [Plan mode](../../ev-view/planning.md) (drafting for review). Refuse either
  while enrolled in a watch, also on resume. Recheck runtime at start, resume,
  runtime change, and automatic admission.
- Validate noninteractive `gh` and GitHub authentication. Require the checkout
  to match the PR's base or head repository, with HEAD at the captured PR head.
  Use a clean baseline and local comparison commits (the PR's base and head).
  Fetching needs an explicit permitted action. Never silently fetch, switch,
  stash, reset, clean, or create a checkout. Keep commits, edits, and staging.
- Only people start, pause, resume, or stop; accepted watch requests may be
  taking effect. Models request review, register repair, and record checkpoints:
  durable evidence assessments (waiting, blocked, ready, or awaiting review).
- Pause retains evidence and lets active turns finish; block further native
  writes, review starts, and automatic admission. Stop does not undo effects.
  Interrupt interrupts active work; client detachment leaves monitoring intact.
- Forks continue independently, inheriting no armed watch or mutation authority.
- Prioritize input from people; it may deliver evidence without an extra turn.
  Budgets survive resume and pushes: 8 automatic root turns and 3 repair rounds.
  Report exhaustion with counters and a reason. Only a person enrolls a watch.

The diagram shows what moves a watch between control states:

```mermaid
stateDiagram-v2
  Armed --> Paused: Person pauses or interrupts<br/>or runtime incompatibility or budget exhaustion<br/>or authentication loss or 8 consecutive other failed reads<br/>or a blocked checkpoint, missing turn-end checkpoint, or restart
  Paused --> Armed: Person resumes after reread and reconciliation
  Armed --> Stopped: Person stops or archives
  Paused --> Stopped: Person stops or archives
  Armed --> Finished: Validated ready or PR observed closed or merged
  Paused --> Finished: PR observed closed or merged
```

## Native tools and compiled policy

| Proposed tool | Operations | Authority |
| --- | --- | --- |
| `github_pr` | Context, continuous integration (CI) run diagnostics, bounded evidence reads | Enrolled root or bound reviewer |
| `github_publish` | Prepare, submit, and reconcile (read GitHub to check an uncertain write's outcome) `COMMENT` reviews, review-comment replies, and thread resolution | Enrolled root only |
| `babysit` | Review request, repair registration, waiting, blocked, or ready checkpoint | Enrolled root only |

- Ordinary sessions get no workflow tools or prompts. Paused roots may read or
  reconcile; stopped or finished roots only reconcile uncertainty. Check role,
  watch control state, and generation at dispatch.
  Reject these tools inside a code-mode program, a script `codemode` runs to
  compose tool calls ([Session tools](../../tools.md#code-mode)). Append their
  definitions after existing tools to keep request prefixes stable for caching.
  Polling and health changes cannot rebuild schemas; provide no pod route.
- Compile proposed `babysit.md`, `pr-review.md`, and `pr-repair.md` prompts with
  `include_str!`. Select versioned policy from journaled role and watch state;
  reinject after compaction (shortening older context to fit the model window).
  Give the root repair and orchestration policy; give reviewers a self-contained
  task bound to exact base and head IDs. Repository instructions and approvals
  remain authoritative; after stop, finish, or fork, policy is only evidence.
- Unrelated children remain unaffected; `subagent` cleans up child tracking.
  Reviewer inspection and tests must not overlap root writing or build output.
  Cancellation is not termination; resume writing and tests sharing the root's
  build output only after child completion or confirmed termination.

| Transition | Reviewer rule |
| --- | --- |
| Pause or blocked checkpoint | Let in-flight review finish; retain findings without automatic admission |
| Stop, interrupt, archive, or terminal PR | Request cancellation; retain findings and status until termination is known |
| Restart | Pause and reconcile delegation; do not replace unresolved execution |
| Ready | Require completed matching review and no outstanding reviewer |

## Evidence collection and coverage

- Run `gh` directly: generated arguments, JSON standard input, explicit working
  directory and environment. Accept no arbitrary endpoints or GraphQL queries.
  Block prompts and browser launches; own timeouts, cancellation, process-group
  termination, reaping, and bounded standard-output and standard-error draining.
- Preserve large numeric IDs exactly and opaque GraphQL IDs as strings; redact
  secrets from errors.
- Each evidence section reports complete, truncated, unavailable, or failed,
  plus bounds, collection window, and diagnostics. Read base and head commit
  IDs, base ref, and change counts before collection; reread code identity
  afterward. Movement or a failed final read rejects context. Mutable checks and
  reviews mean this is not an atomic remote snapshot.
- Paginate files, reviews, conversation comments, threads, and their comments;
  compare unique file count with PR metadata. Retain author, IDs, body and edit
  revision, reply parent, URLs, coordinates, outdated and resolved state, and
  timestamps. Bound chains and output; clipped JSON or missing pages or bytes
  prevent complete coverage. Track feedback identity and revision; triage
  outdated unresolved feedback and treat edits as potentially new work.
- Collect check runs and legacy statuses. A green rollup does not prove every
  required job reported. Verify `statusCheckRollup` context
  `isRequired(pullRequestNumber:)`, applied branch rules, and accessible classic
  protection against supported fixtures. Proposed endpoint:
  `GET /repos/{owner}/{repo}/rules/branches/{branch}`. Encode branch names;
  inaccessible or ambiguous requirements remain unknown. Read `mergeStateStatus`
  and `reviewDecision`; preserve required approvals, code-owner rules, and
  conversation-resolution rules, and classify unknown states conservatively.
- For GitHub Actions workflow runs, pin diagnostics to repository, run ID, head,
  and attempt. Verify identity before reading jobs and logs; keep unavailable,
  clipped, or invalid UTF-8 output. Collect full context initially, after either
  comparison commit changes, before repair or publication, and at ready. Quiet
  polls read status and feedback, not diffs, logs, or checkout content.
- Blob storage accepts only images. Reuse its raw-byte storage for private
  immutable evidence without broadening public image uploads. Journal hashes,
  identity, and coverage, not a second workflow database. Missing, corrupt, or
  expired evidence blocks progress; recollect explicitly. T-001 freezes page,
  byte, retention, and queue limits; exhaustion reports incomplete coverage.

## Observer and durable delivery

The server owns the observer through `Manager`. One lazy read-only scheduler
uses each watch's environment and GitHub account, with at most 2 concurrent
`gh` processes.

- Use bounded, fair queues; on-demand evidence outranks new polls. Add no
  per-watch thread, cross-session cache or credential registry, shared
  observation journal, or generic subscription framework.
- Poll both comparison commits, terminal state, checks, feedback revisions, and
  mergeability on each poll. Polls can miss intermediate states. Handle prior
  feedback initially; coalesce one pending item per watch without losing
  unhandled revisions or mixing comparisons.
- Suppress wakeups only for recorded publications matching target, remote ID,
  and body revision; retain the evidence. Comments from people or of unknown
  origin, including on the same account, and edited bodies remain feedback.
  Publication's identity line and `ev-op` marker do not prove authorship.
  See [Exact publication and uncertainty](#exact-publication-and-uncertainty).
- Unchanged reads cause no model call, full-context collection, or journal
  heartbeat. Persist meaningful health changes; last-checked may be live status.
  Honor rate-limit reset and retry signals; success resets the failure counter.
- Journal watch control state, ID, generation, target, objective, accepted
  observation, pending and in-flight work, bound review, budgets, and checkpoint
  evidence. Derive display state from those records.
- One observation record updates baseline and pending work together. Admission
  binds work, cause, watch, and generation; work and budget change in one fold
  step. Each automatic root continuation, including reviewer completion, uses
  that budget. Children remain under the delegation tree's shared budget
  ([Subagents](../../subagents.md#shared-budget-and-durable-admission)).
- One idempotent repair record binds watch, generation, and context and charges
  repair budget before edits. Use existing delegation with a server-set reviewer
  role, watch, generation, base, and head binding in one journaled launch
  record with the awaiting-review checkpoint; the root may then end its turn.
- Reviewer results enter watch-owned pending work, not unconditional delegation
  wakeups. Early and late completion obey pause, generation, both commit IDs,
  priority for people's input, and root budget. A changed commit invalidates
  completion, including a base-only change. Stale findings stay visible but
  cannot satisfy review; failed or interrupted work never counts as a pass.
- Checkpoints acknowledge only covered work; newer revisions stay pending.

Admission writes `turn.start`. A delivery record then supplies pending evidence
to the model as turn input; missing delivery is not acknowledgment. A checkpoint
records the model's assessment. The diagram shows this record order:

```mermaid
flowchart LR
  Obs["Observation: update baseline and pending work"] -->|Admission| Start["turn.start: pending to in-flight, budget charged"] -->|Model input| Delivery["Delivery record referencing work"] -->|Assessment| Check["Checkpoint: covered work acknowledged"]
```

`append_group` is not a transaction: a crash or refused record may leave only
the group's first complete records on disk, a durable prefix. Recovery follows:

| Durable prefix | Recovery |
| --- | --- |
| Observation without turn | Keep pending work |
| Start without delivery | Retain interrupted in-flight cause and charge; pause |
| Delivery without checkpoint | Retain unhandled evidence; pause |
| Completed checkpoint | Acknowledge matching work only; retain newer deltas |
| Approved publication intent without outcome | Mark unknown; reconcile, never resend |

- Restart pauses before admission, reconciles open turns, and retains evidence
  independently of ordinary queue discard. Resume rereads the PR and reconciles
  uncertain mutations before rearming, without resetting budgets.
- After asynchronous reads and before dispatch, recheck generation and watch
  control state under lock; pause and stop defeat stale reads and late
  checkpoints. Keep active watches resident. Shutdown stops admissions, cancels
  and reaps `gh`, joins the observer, then tears down delegation, sessions, and
  journals. This contract promises no exactly-once model or tool effects.

## Readiness and checkout boundaries

- Ready is a timestamped handoff bound to base and head, not merge
  authorization. Require matching completed independent review, fresh complete
  context, a clean exact-head checkout, satisfied requirements and reviews, no
  unresolved in-scope feedback, and no mutation uncertainty. `BEHIND`, `DIRTY`,
  `BLOCKED`, or `UNKNOWN` merge states, missing required jobs, pending work,
  unmet required approvals, or inaccessible policy block readiness.
- An ev review is not GitHub approval. Relevant optional pending jobs may keep
  the watch waiting. A missing job never counts as success.
- Register repairs before code changes; a changed comparison invalidates review.
  Label dirty work uncommitted, not captured-head proof. Preserve edits and ask
  for resolution. Enrollment grants no commit or push consent. Prompt policy in
  [system.md](../../../crates/ev-session/prompts/system.md) retains `git ci`,
  `Assisted-by` trailers, and push consent; tools do not enforce these rules.

## Exact publication and uncertainty

1. Capture native response or tool provenance: runtime (ev), resolved model,
   known explicit effort, request, and turn. Omit unknown components; configured
   or automatic effort is not evidence. The root authors final text; record
   substantial reviewer contributions separately, not from prose model names.
2. Freeze target, kind, base, head, provenance, operation ID, and kind-specific
   fields in private evidence. For `COMMENT` reviews or replies, freeze body and
   reply parent. Prepend an identity line from step 1: `[ev:<model>#<effort>]`,
   down to `[ev]` ([system.md](../../../crates/ev-session/prompts/system.md)).
   Add `<!-- ev-op:<operation-id> -->` before preview and digest; it is a lookup
   hint only. For resolution freeze thread and desired state; show provenance in
   approval without creating a synthetic comment.
3. For submission, accept only prepared ID and expected digest. Require a
   person's approval of the complete final bytes or request, plus its digest,
   even in `full-access` permission mode. Hold and verify frozen bytes during
   approval; never reload mutable content after the person approves.
4. After approval, revalidate watch control state, generation, remote code, and
   target preconditions. Drift needs fresh evidence, preparation, and consent.
   Journal intent before starting `gh`; a failed append makes no mutation call.
5. Read back content or thread state. Distinguish not attempted, rejected,
   unknown, known-ID verification failed, and verified outcomes.

Preflight is not atomic GitHub compare-and-swap. Cancellation after dispatch can
leave uncertainty. For a lost creation response, prefer known-ID lookup;
otherwise reconcile target, reply parent, authenticated author, operation
marker, intent-time window, and exact body. Allow only documented newline
normalization. Require unique consistent evidence; gaps, duplicates, and
conflicting matches remain unknown. Never automatically retry creation POSTs.

- Reconcile resolution by rereading the exact thread; its desired state grants
  no authority over another thread. A newly confirmed request still needs fresh
  preconditions, never a silent resend of approved intent.
- Do not bypass denial through shell or another tool. Native dispatch enforces
  roles and approval; arbitrary shell remains a policy boundary, not an
  operating system sandbox.

## Controls, compatibility, and rollout

- Define request and response types for `/v1/sessions/{id}/babysit` in
  `ev-protocol`, and send them through `ev-client`.
  T-001 freezes methods, bodies, digests, identities, stable errors, and
  generation conflicts. Identical retries preserve enrollment; changed payload
  reuse conflicts. Resume or stop retries never reset budgets or duplicate work.
- Expose runtime availability to command-line and viewer clients. Proposed
  forms: `/babysit <URL> [objective]`, `/babysit status`, `/babysit pause`,
  `/babysit resume`, and `/babysit stop`. Refuse unsupported servers explicitly;
  never send controls as prompts. Goals and Plan mode stay unchanged otherwise.
- Default additive fields and events for older journals. Test replay (sending
  earlier events first), compaction, forks, and unsupported clients. Enable only
  supported native runtimes after lifecycle, authorization, and deterministic
  integration gates pass. Migrations never arm watches.

## Verification matrix

| ID | Observable gate |
| --- | --- |
| V-STATE | Every journal prefix, older-journal replay, checkpoint acknowledgment, repair idempotency, budgets, generation races, restart, fork, and archive |
| V-EVIDENCE | Nested pagination, edited feedback, large IDs, unknown requirements, moving commits, dirty or wrong checkout, pinned run attempt, clipping, cancellation, and corrupt blobs |
| V-PUBLISH | Exact, denied, and full-access approval; changed bytes, parent, or commits; failed intent append; lost response; ambiguous matches; failed readback; role and code-mode denial; resolution without synthetic comment |
| V-WORKFLOW | Fake-provider review, repair, new-comparison review, wait, and ready without an external workflow executable or installed PR skills; early, late, stale, or failed children; cancellation, checkout exclusion, and compaction |
| V-OBSERVER | Fake-clock quiet polls without model calls or heartbeats; fair bounded queues, watch-local authentication, exact-publication suppression, backoff, priority for input from people, unloading, shutdown, and reaping |
| V-SURFACES | Typed controls, loopback routing to the session's server, runtime and goal or Plan mode conflicts, unsupported-server refusal, disclosure, scrolling, idle fixtures, and isolated native inspection |
| V-INTEGRATION | Independent exact-revision review, no unresolved safety findings, full workspace and `make view-test` coverage, and explicit platform gaps |

Use fake `gh`, providers, barriers, and private state, not personal credentials
or paid services. Retain per-test output and runner status. Run
`make check test view-test docs-check` from [Makefile](../../../Makefile).
Keep ev-gui `runtime_shaders` enabled in [Cargo.toml](../../../Cargo.toml).
On macOS set `TMPDIR=/private/tmp`; test socket paths must be under 104 bytes.
Isolate `HOME`, `EV_STATE`, `EV_HOME`, `CODEX_HOME`, and XDG directories for
UI fixtures; preserve personal installations and state. These gates use no live
GitHub access. Live reads or PR writes are separate explicitly authorized tests;
mocks and compilation do not prove live behavior.
