# Native PR babysitting: implementation tasks

These tasks for [Native PR babysitting](../002-native-pr-babysitting.md) are
proposed, not shipped. They define T-001 through T-007. Keep one writer per
checkout; overlapping work is read-only review, not competing source,
Git-index, or build-output writers. Each task depends on the contracts it
uses, and enrollment stays unavailable until workflow and observer gates
pass. A session is one unit of agent work owned by the ev server; its
journal is the append-only, durable record of that work.

## T-001: Freeze contracts and failing fixtures

**Description:** Define the durable watch, event, role, and provenance
contracts before implementing effects.

**Context:** Control retries, journal recovery, delegation, permissions, and
GitHub response schemas constrain every dependent task. Use an independent
contract critique with one serial writer.

**Outcome:** Bounded wire contracts and fixtures expose unsafe transitions.

**Scope:** Protocol contracts and fixtures. Prove required-check mappings;
define control retry identities, finite bounds, terminal-PR policy, and
compatibility with existing journals.

**Out of scope:** Enrollment and external effects.

**Dependencies:** None.

**Acceptance criteria:**

- [ ] Missing, stale, and unknown cases have explicit representations.
- [ ] Journal-prefix, budget, and base-only invalidation fixtures fail before
  the corresponding implementation.

**Verification:** Use V-STATE in the [Contract][verification] to exercise
whole-record prefixes, compatibility, and invalidation rules. Freeze methods,
request identities, generation conflicts, and errors before handlers.

## T-002: Implement bounded GitHub evidence

**Description:** Collect GitHub evidence with explicit coverage and bounds.

**Context:** Use the session environment, cancellation, checkout identity,
and captured run attempts. One serial writer may overlap read-only fixture
review.

**Outcome:** Evidence distinguishes complete, truncated, unavailable, and
failed collection without treating missing data as success.

**Scope:** Private transport and reads, evidence types, read-tool schema and
dispatch, and private blob-storage factoring. Preserve image attachment
behavior in [blobs.rs](../../../crates/ev-session/src/blobs.rs) and track
coverage per section. Invoke `gh`, the GitHub command-line client, directly
with argument vectors and JavaScript Object Notation (JSON) standard input,
not generated shell scripts.

**Out of scope:** Publication and cross-session caches.

**Dependencies:** T-001.

**Acceptance criteria:**

- [ ] Clipped JSON, changing base or head comparisons, incomplete nested
  pagination, and absent requirements remain incomplete or blocked.
- [ ] Diagnostics bind to the captured repository, run, commit, and attempt.

**Verification:** Pass V-EVIDENCE in the [Contract][verification], including
cancellation, corrupt blobs, large IDs, and dirty or mismatched checkouts.

## T-003: Implement exact-approved publication

**Description:** Prepare, approve, submit, and reconcile immutable requests.

**Context:** Request drift needs fresh consent. An ambiguous remote outcome
requires reconciliation, not a blind retry. Use one serial writer and an
independent safety review. Inspect the approval lifecycle, response
identity, private evidence, and the limits
of the fixed-repository bug-reporting mechanism in
[github.rs](../../../crates/ev-session/src/bugs/github.rs).

**Outcome:** Every supported publication has a frozen request and an
explicit outcome, including uncertainty.

**Scope:** Publication preparation, durable intent and outcomes, mandatory
human approval, provenance capture, and reconciliation fixtures. Support
only `COMMENT` reviews, review-comment replies, and thread resolutions.
Freeze attribution and the operation marker before computing the digest.

**Out of scope:** Other GitHub mutations and blind creation retries.

**Dependencies:** T-001 and T-002.

**Acceptance criteria:**

- [ ] Human denial prevents effects even in `full-access` permission mode.
- [ ] Changed bytes, targets, or preconditions require fresh consent.
- [ ] Uncertain effects stay visible and cannot satisfy ready.

**Verification:** Pass V-PUBLISH in the [Contract][verification], including
lost responses, failed durable-intent appends, ambiguous matches, and failed
readback. Never replay a creation request to discover whether it succeeded.

## T-004: Embed review and repair with bound reviewer admission

**Description:** Embed workflow policy and bind independent review to its
watch, generation, base commit, and head commit.

**Context:** Review admission must respect goal and Plan mode exclusion,
delegation delivery, hosted-runtime limits, and actual response provenance.
Use one runtime and prompt writer with independent read-only critique.

**Outcome:** Review, repair, and checkpoints run without an external skill
toolkit or installed PR skills.

**Scope:** Three compiled policy prompts, role-bound delegation, native tool
gates, checkpoint and repair logic, and compaction integration. Use the
existing prompt-loading mechanism in
[prompts.rs](../../../crates/ev-session/src/prompts.rs) and delegation in
[delegation.rs](../../../crates/ev-session/src/delegation.rs).

**Out of scope:** Reviewer publication and unconditional wakeups from
reviewer completion. The root session, which has no parent, authors
publication bodies.

**Dependencies:** T-001, T-002, and T-003.

**Acceptance criteria:**

- [ ] Reviewer completion creates watch-owned pending work and obeys watch
  admission and budgets.
- [ ] Unsupported runtimes, stale reviewer results, and missing checkpoints
  block progress rather than bypassing requirements.

**Verification:** Pass V-WORKFLOW in the [Contract][verification], including
reviewer cancellation, checkout exclusion, compaction, and operation without
external workflow dependencies.

## T-005: Add the shared observer and complete lifecycle

**Description:** Schedule watches and admit durable pending work without
spending model turns on unchanged observations.

**Context:** Human-input priority, session locks, process handles, and
reviewer completion constrain races. Use one session-runtime writer with
race-focused review.

**Outcome:** Monitoring remains bounded and controllable across pause,
restart, archive, and shutdown.

**Scope:** A manager-owned observer, pending work and admission, health and
backoff, budgets, unload, restart, fork, archive, shutdown, and fixtures.
Persist pending work before admission. Join the observer before journal
teardown.

**Out of scope:** Cross-session caches and resetting budgets on resume.

**Dependencies:** T-001, T-002, and T-004.

**Acceptance criteria:**

- [ ] Quiet reads cause no model work or journal heartbeat records.
- [ ] Stale results cannot revive stopped watches.
- [ ] Shutdown cancels and reaps owned processes before releasing journals.

**Verification:** Pass V-STATE and V-OBSERVER in the [Contract][verification]
with fake clocks, bounded queues, authentication failures, rate-limit
signals, and lifecycle races.

## T-006: Add typed controls and native presentation

**Description:** Expose controls through the owning server and present
watch state without fabricated model activity.

**Context:** Capability negotiation, goal and Plan mode activation, evidence
disclosure, and manual scroll anchors shape the client contract. Use one
application programming interface (API), command-line interface (CLI), and
viewer writer after overlapping composer work settles. The composer is the
viewer's message input.

**Outcome:** Clients distinguish accepted controls, queued work, execution,
monitoring health, and completion.

**Scope:** Protocol, client, and server controls; CLI and viewer parsing;
feed, status, and sidebar rendering; and surface fixtures. The feed shows
one session. The owning server executes controls, and unsupported-server
errors stay explicit.

**Out of scope:** Turning recognized controls into prompt text, synthetic
model messages for polls, forced tail scrolling, and idle animation.

**Dependencies:** T-001, T-004, and T-005.

**Acceptance criteria:**

- [ ] Controls work locally and through loopback routing to the owning
  server, with explicit refusal when unavailable.
- [ ] Evidence updates preserve scroll and disclosure state.

**Verification:** Pass V-SURFACES in the [Contract][verification], including
runtime conflicts, unsupported-server refusal, and isolated native viewer
inspection.

## T-007: Verify the integrated feature and document rollout

**Description:** Verify a stable candidate and document supported behavior.

**Context:** Use independent implementation review and one build owner.
Inspect the exact candidate revision, verification evidence, private viewer
fixtures, and unsupported-platform limits.

**Outcome:** Rollout exposes only verified runtimes and states material gaps
without claiming that mocks prove live behavior.

**Scope:** Integration fixtures, current-behavior guides and routes, and
bounded review corrections. Run `make check`, `make docs-check`, `make test`,
`make view-check`, and `make view-test` with per-test output and preserved
runner status for tests. Keep private viewer checks separate from personal
installation and state.

**Out of scope:** Implicit authorization for live GitHub access, commits,
pushes, or publication. Each requires separate scope.

**Dependencies:** T-001, T-002, T-003, T-004, T-005, and T-006.

**Acceptance criteria:**

- [ ] Every verification ID passes or names a material gap. Unresolved
  safety findings prevent rollout.
- [ ] Existing sessions remain unaffected, and no migration arms a watch.

**Verification:** Pass V-INTEGRATION in the [Contract][verification] and
review every gate in the matrix. Report skipped tests and platform limits
separately. Compilation and mocks do not prove live GitHub behavior or
behavior on another operating system.

[verification]: contract.md#verification-matrix
