# Child-session lifetimes: verification

The proposed acceptance gates for
[Child-session lifetimes](../003-child-session-lifetimes.md) are the tests
and checks its implementation must pass before it ships; the lifetime and
completion policy is not shipped. A child session is a unit of agent work
that a parent session delegates through the `subagent` tool; see
[Subagents](../../subagents.md). The gates test that a child's completion
checks stay bounded and that archival preserves results and files. Read
the [Contract](contract.md) first for the proposed states and limits.

These terms come from the [Contract](contract.md), which draws the
assignment flow:

- *Assignment*: the task a parent gives a child.
- *Turn*: one model turn, from model input to final reply.
- *Candidate*: the child's proposed final answer.
- *Audit*: one independent completion check of a candidate by Jev, ev's
  judge, an external service that returns a verdict on the evidence; see
  [Decisions in scripts](../../decide.md).
- *Checking*: the assignment's phase from its candidate until its seal.
- *Seal*: the durable, immutable outcome written once.
- *Execution status* and *completion classification*: separate seal fields.
  Execution status says how the run ended (`done`, `error`, or
  `interrupted`); completion classification assesses the work (`verified`
  or a nonverified value).
- *Correction*: the one permitted extra turn before a second audit to
  address a gap or uncertainty Jev identifies, producing evidence or
  reporting a concrete blocker.
- *Nonverified*: any completion classification other than `verified`,
  namely `incomplete`, `blocked`, `unverified`, `error`, or `interrupted`.
- *Settled*: a child whose assignment is sealed and for which every
  safe-archival condition in the Contract holds.
- *Retirement*: archiving a settled child while preserving its files and
  journal, the ev server's append-only durable session record.
- *Lifetime*: a launch setting, either `task` (the default when omitted),
  which permits automatic retirement, or `persistent`, which keeps the
  child open after its assignment ends.
- *Client*: a program that calls the server's application programming
  interface (API), such as the command line or the viewer; the server owns
  every session independently of its clients.
- *Takeover*: new accepted human input or an explicit action to take
  control, which makes a client the session's sole controller.

Use fake providers and auditors, private session stores, deterministic
barriers (test hooks that pause a step at a chosen point so a race runs the
same way every time), and local loopback transport. Default tests must not
need personal credentials, paid Jev requests, live-session archival, or
workspace cleanup. The `V-*` section IDs identify the acceptance gates cited
by [Implementation tasks](tasks.md) and
[Child-session lifetimes](../003-child-session-lifetimes.md).

## V-DEFAULT: Lifetime and compatibility

- Launch with omitted lifetime and with explicit task lifetime. Assert that
  the parent's launch record (its durable request to start the child) and
  the child's origin record (which names that launch) both persist the
  resolved lifetime, and that completion uses the bounded audit that
  V-AUDIT specifies: at most two audits and one correction.
- Launch an explicit persistent child. Assert that it stays open after its
  initial assignment and that no audited goal is implicitly installed. An
  audited goal can request another turn after a completion check;
  `after_turn` in [goals.rs](../../../crates/ev-session/src/goals.rs)
  implements this loop.
- Read records without lifetime metadata. Treat the assignment as complete
  when the child's first task turn ends, whether it succeeds, fails, or is
  interrupted. Never auto-archive those children.
- Reject an unknown lifetime, and a lifetime passed to wait, stop, or
  archive. Assert that the rejection happens before any launch or policy
  change.
- Never auto-archive human-created root sessions (sessions that have no
  parent). A fork, an independent continuation from a recorded message,
  inherits no child ownership, audit continuation, or retirement authority.
- Let the server unload an idle session that stays open: drop it from
  memory and close its journal until the next access loads it again, as
  implemented in [unload.rs](../../../crates/ev-session/src/unload.rs).
  Assert that unloading never marks the session archived or loses its
  journal.

## V-AUDIT: Bounded independent completion

Permit at most two audit attempts and one corrective turn per task-scoped
assignment.

| Case | Expected result |
| --- | --- |
| First check returns `verified` | One Jev invocation, no correction, and one sealed `verified` outcome |
| First gap corrected; second check returns `verified` | Two Jev invocations, one correction, and one sealed `verified` outcome |
| Second check not `verified` | Explicit `incomplete`, `blocked`, or `unverified` result; no third audit or model turn |
| First check finds the child awaiting user input or a tool-call approval | `blocked` result; no inferred permission or autonomous retry |
| Recoverable uncertainty | At most one evidence-producing correction, not a yes-only self-report |
| Jev disabled, unavailable, malformed, or out of budget | Explicit `unverified` outcome; no permanent checking state |
| Execution error or interruption | Terminal `error` or `interrupted` outcome; no auditor-driven continuation |
| Pending descendant work | No `verified` seal; correction awaits results or seals a nonverified outcome |
| Evidence truncated to fit the audit input | Retained coverage counts and truncation flags; a judgment on truncated evidence never proves that unseen checks ran |

- Record each audit attempt durably before dispatching its Jev call,
  including attempts whose calls fail. Record each correction admission
  durably before starting that correction. If the store refuses either
  record, assert that the call or correction does not start.
- Assert that audit evidence retains original intent, authorization, and
  actual tool results. Assert that the correction and control records the
  server writes itself never count as human authorization in audit
  evidence, and keep the verdict mapping of `parse` in
  [audit.rs](../../../crates/ev-provider/src/audit.rs).
- Exercise auditor panic, cancellation, concurrent budget claims, stale
  candidates, and unknown outcome classifications. Assert that each case
  ends in an explicit seal, never grants a third audit or a second
  correction, never resets the audit or correction budget, and never
  leaves the assignment checking.

## V-RESULT: One completion boundary

- Feed one journal's events to each result reader: the local `Task` reader
  in [task.rs](../../../crates/ev-session/src/delegation/task.rs), the remote
  `Observation` reader in
  [remote_children.rs](../../../crates/ev-session/src/remote_children.rs),
  and the accepted-task evidence that `accepted_delegated_task` in
  [coordination.rs](../../../crates/ev-session/src/coordination.rs) builds
  from the child's stored journal lines.
  Deliver the events both as a replay (the events so far, sent first) and
  live. Each reader folds them (applies each event in order to build state).
  Assert that an explicit seal produces identical text, execution status,
  and completion classification in every reader.
- Assert that a candidate has no terminal assignment outcome and does not
  release its reservation in the shared active-subagent budget, the cap on
  concurrent descendant assignments described in
  [Subagents](../../subagents.md). Reservations also retain capacity for
  uncertain launches.
- Forward correction activity and approval requests using the correction's
  actual turn, without exposing another client's approval.
- Preserve the sealed result across later human turns and duplicate requests.
- Deliver nonverified and failure classifications to the parent, rather than
  presenting every finished assignment as successful.
- Hold a grandchild's assignment unfinished at a barrier just before and
  just after each stage: candidate, checking, correction, and seal. Assert
  that the child never seals `verified` while that work is pending, and
  that the grandchild's late result starts no generic model turn.
- Assert that a delegation-result wake, triggered when a descendant's
  result arrives, cannot start a model turn that bypasses the audit or
  correction limits. Preserve results arriving after seal without
  restarting the model.
- Release only the sealed assignment's capacity. Active descendants retain
  their own reservations.

## V-RETIRE: Results and files survive

- After seal, make the parent's append of the child's sealed outcome to
  its own journal (the parent's outcome record) stall, and in a separate
  case make it fail. Assert that retirement waits until that record is
  durable.
- Confirm that a parent-recorded result suffices even when the parent model
  is idle or paused.
- Retire a default task without an extra model turn. A result link opens
  the child's sealed result from its parent's feed, the viewer surface that
  shows one session ([Feed](../../ev-view/feed.md)). Keep that link working
  after archival.
- Keep persistent children and children without lifetime metadata open.
  Permit explicit immediate-parent archive only when the child is settled.
- Reject requests for non-owned or running children, wrong origins, and
  stale requests. Neither stop nor wait may report archival.
- At a barrier, race archival against accepted input, a client taking
  control, a running shell, pending output, and in-use resources.
- Assert that archival does not cancel work or discard input to satisfy its
  safety conditions. When the server cannot tell whether a process is
  still running, assert that archival stays blocked.
- Compare all fixture workspace bytes, evidence, and journals before and
  after archival. Require preservation.
- Lose the archive response, fail resource cleanup, and retry. Reconcile the
  exact state without duplicate destructive effects.
- Distinguish an archived session with pending cleanup from confirmed
  retirement.

## V-NESTED: Transitive retention

- Exercise a task child with a task grandchild, a task child with a
  persistent grandchild, and a persistent child with a task grandchild.
- Retire task descendants bottom-up after preserving their outcomes.
- Keep a persistent descendant discoverable, and name it as the reason each
  auto-retiring ancestor stays open.
- Release a terminal task's active-assignment slot even when its session
  must remain open.
- Reject parent archival that would orphan unresolved retirement. Do not
  implicitly detach, reparent, or cascade archival to descendants.
- Test active lists, archives, and ancestry together, not only the
  task-status predicate.

## V-RECOVERY: Every durable prefix

A durable prefix is the sequence of journal records persisted up to a
particular stage, with no later records; recovery must work from each such
stopping point.

- Restart after each durable stage: candidate end, audit attempt, audit
  reply, correction admission, correction start, correction end, assignment
  seal, parent outcome, child archival, and the recorded retirement result
  or reason it remains pending or blocked.
- Exercise full storage, refused appends, and partial grouped writes as
  well as clean shutdown.
- Assert that no durable prefix loses the result, repeats uncertain tool
  effects, or resets the audit or correction budgets.
- Crash during checking and during correction. Require an honest terminal
  outcome rather than replaying the model turn.
- While an audit waits at a barrier, submit new human input or take control
  through each control-claiming path. Seal the original assignment with
  execution status `interrupted` and completion classification `unverified`,
  release its slot, preserve new work, and keep the session open.
- Confirm that original-input retries and passive reads do not count as
  taking control.
- Stop without an active turn. Assert that checking terminates and late
  audit results cannot overwrite either a stop or control-takeover outcome.
- Invalidate evidence without new human input. Assert that this cannot
  strand checking or silently start a third audit.
- Exercise unload, parent archival, cancellation, and shutdown while
  retirement is pending. Assert that unload keeps the pending retirement
  obligation and parent archival is rejected while it remains unresolved.
  Cancellation must preserve durable recovery facts. Assert that shutdown
  cancels and joins owned operations while preserving the facts needed to
  resume retirement after restart.

## V-REMOTE: Negotiation and uncertainty

- Use loopback servers with and without each proposed capability from the
  [Contract](contract.md): lifetime, sealed completion, and retirement. Also
  cover unavailable peers and a child whose origin record names a
  different parent or launch than the request. Refuse unsupported task mode
  before launch, and keep explicit persistent compatibility.
- Lose create and submit responses. Exercise partial replay, interruption
  during audit while the remote session snapshot reports no active
  `current_turn`, a lost retirement response, restart on either side, and
  an absent journal.
- Assert that none of these responses causes blind resubmission of the
  original task or a report of unconfirmed archival.
- Drive the retirement retry clock through the eight attempts and the pause
  that follows, as the [Contract](contract.md) specifies. Assert that an
  explicit archive retry or a reconnection rechecks current facts.
- Do not treat a missing capability, timeout, generic closed error, or an
  incomplete page of a paginated listing as proof that the child is settled.
- Match remote task evidence and capacity release to local outcomes for
  every completion classification.

## V-UX: Truthful presentation

- Show task and persistent lifetimes, checking and correcting phases,
  `verified` and nonverified completion, and pending and blocked retirement.
- Remove archived children from active lists while retaining access through
  parent result links and archive navigation.
- When a child is archived while the viewer shows it, make that feed
  read-only without losing focus, selection, expanded sections, or manual
  scroll position.
- Expose the ID of each descendant that blocks retirement, unavailable
  auditing, paused retries, and cleanup uncertainty locally and remotely.
- Check that the `subagent` tool schema, the built-in session prompts, and
  help text describe server policy and require children to await results
  needed for their final answer. Do not delegate retirement to another
  agent's cleanup instructions.

## Integrated gates and evidence

These gates verify [T-005](tasks.md), the final integration and
independent-review task. Install the
[build prerequisites](../../../README.md#build-and-install), plus uv and
Python 3.10 or later for `make docs-check`, and run from the repository
root. Run only one build or test command at a time in the checkout.

On macOS, set `TMPDIR=/private/tmp` in the test shell to keep nested socket
fixture paths short. Unix socket paths have an operating-system length
limit; `bind_socket` in
[lib.rs](../../../crates/ev-server/src/lib.rs) reports overly long paths.

Run each gate as a separate command with per-test output. Record its exit
status before starting the next command. A failed gate does not skip the
remaining gates:

```sh
make check
make test
make view-check
make view-test
make docs-check
```

The targets in [Makefile](../../../Makefile) keep the gate scope centralized:
`make check` covers formatting, crate boundaries, and strict Clippy checks;
`make test` includes installation fixtures and workspace tests;
`make view-check` and `make view-test` select every viewer crate.

Report ignored tests, live integration checks, platform-specific checks,
and environment failures separately. Local fake-provider and loopback
passes do not prove behavior on live remote servers, on another operating
system, or in the installed viewer. Obtain independent review of the final
diff, and renew affected evidence whenever that diff changes.
