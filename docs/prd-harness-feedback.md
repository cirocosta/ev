---
status: implemented
This document records the pre-migration Go design and measurements. Paths below
refer to Git history before the Rust migration; they are not current build instructions.

created: 2026-10-24
updated: 2026-10-24
---

# Evidence-driven harness feedback

## Purpose

Reduce uninformative tool round trips and make recovery decisions clearer without
silently retrying effects, changing cancellation semantics, or introducing a new
scheduler. This plan was derived from read-only inspection of local ev journals;
raw transcripts, configuration, credentials, and user task content are excluded.

## Goals

- Give empty shell polls actionable, advisory backoff guidance.
- Explain child wait outcomes using existing last-observed delegation state.
- Help agents recover from missing file paths with bounded discovery hints.
- Preserve existing safety and ownership boundaries and prove changes with tests.

## Non-Goals

Automatic command retries, automatic path substitution, parent-to-child follow-up
input, persistent shell-output retention, provider retry changes, UI changes, and
journal recovery redesign are outside this PR.

## Solution Design

Three independent workstreams improve feedback at existing tool boundaries:

1. Empty-running shell polls include an optional suggested wait, bounded by the
   existing 30-second maximum. The hint is advisory; explicit waits remain intact.
   Use stateless advice: double the requested wait with a 10-second floor and
   30-second ceiling, without adding counters or state.
2. Child wait timeout/yield responses identify the child and its last-observed
   durable delegation status/error, include existing subagent facts, and explain
   that background observation delivers results automatically. Do not describe
   observed status as verified current activity. Clarify mutually exclusive launch
   and existing-child arguments in descriptions and validation errors.
3. Missing read_file paths retain their original error and add a bounded hint
   naming an existing ancestor and sorted names from a bounded directory sample.
   Do not recursively search, read candidate contents, substitute a path, or mask
   non-ENOENT errors. Cap discovery at six ancestor attempts, 32 directory
   entries consumed, five names displayed, and 1 KiB of hint text.

### Evidence and limits

Three independent analyses inspected overlapping samples; their denominators must
not be summed. A 20-session sample (1,197 tool calls, cutoff at this audit's start)
contained 50 empty-running results among 196 shell polls across eight sessions;
34 used waits at most one second. Example: session
`fa00fcaa43df73750645ffeb8ad95071`, results 151, 155, 159.
The same sample had six missing-path failures across four sessions (five among
250 read_file calls, one among 12 glob calls). Session
`6221cd7a651f00b552ed1162877ccd64`, results 20 and 23, illustrates incorrect
nested paths. This PR improves read_file only, not search-root errors.

A separate 35-journal sample found nine consecutive child wait timeouts in
`ffdc3357843724e66be5a0e79e1e9439`, events 57–99. Mixed task/session requests
were rejected there at event 54 and in `65441921b0d7153ddbf5af2c2a5a92c2`
at event 152. Samples include related parent/child sessions and active work, not
independent completed tasks. These observations establish friction, not a measured
speedup or proof that children were stuck.

Deferred findings: explicit follow-up input needs an idempotent owned-input
contract; expired shell-process tombstones need a clear output-expiry contract;
build-artifact filtering needs an explicit-root escape hatch; stop errors need
phase-aware evidence. Current journal recovery already cancels producers after
storage failure, so historical disk errors do not justify redesigning it.

## Target Architecture

Keep shell process ownership in internal/shell, tool presentation in internal/tool,
and delegation ownership/observation in internal/session. Reuse event.SubagentFacts
rather than adding durable state. No SDK event shape or Rust protocol changes.

## Invariants

- Polls never rerun commands or change requested waiting/cancellation behavior.
- A timeout neither stops a child nor claims its current activity or completion.
- Child ownership, terminal delivery, and steering behavior remain unchanged.
- Missing paths remain errors; hints do not mutate files or expose file contents.
- No live historical-session loading or private journal data enters the repository.

## Observability

Use existing shell/delegation facts and concise tool response text. Deterministic
regressions establish response contracts. Do not add heartbeat events or claim
latency improvements without measurement. PR checks report actual coverage gaps.

## APIs

The model-facing shell poll JSON may include optional suggested_yield_ms only when
running with empty output. Existing fields and explicit yield_ms behavior remain
unchanged. Subagent wait text/facts become more informative; request operations
stay launch, wait, stop, and models. read_file error text gains bounded hints.

## Security

No credential access, automatic retries, implicit file selection, recursive error
search, or new external calls. Only inspect directory entries already accessible
to the tool account. Tools retain their existing permissions model, not a sandbox.

## UX

Feedback must tell agents what they can safely do next. Suggested waits are not
requirements. Child state is explicitly last observed, and parents can continue
independent work. File hints recommend discovery, not guessed edits.

## User Stories

### US-001: Avoid empty polling loops

**Description:** As an agent, I receive an advisory wait after an empty shell poll.

**Context:** Short repeated polls consume interactions without new evidence.

**Outcome:** The next poll can use a useful interval.

**Scope:** Empty-running shell poll responses.

**Out of Scope:** Automatic waits, retries, and new scheduler state.

**Dependencies:** None.

**Acceptance Criteria:**

- [x] Empty-running polls suggest a bounded wait; output and terminal polls do not.

**Verification:**

- [x] deterministic tests preserve explicit wait and cancellation behavior.

### US-002: Understand child waits

**Description:** As a parent agent, I can distinguish observed child state from a wait timeout.

**Context:** Children are followed in the background and deliver results automatically.

**Outcome:** I can continue useful work without repeatedly waiting for opaque results.

**Scope:** Wait feedback/facts and launch-versus-wait diagnostics.

**Out of Scope:** Follow-up input, stop redesign, and new activity events.

**Dependencies:** None.

**Acceptance Criteria:**

- [x] Nonterminal wait responses identify last-observed status and automatic delivery.
- [x] Mixed launch/wait arguments explain valid alternatives without reinterpretation.

**Verification:**

- [x] tests cover running, unreachable, yielded/canceled, and terminal paths.

### US-003: Recover from incorrect paths

**Description:** As an agent, I receive bounded directory-discovery guidance after a missing read.

**Context:** Guessed nested paths fail even when a nearby directory contains useful clues.

**Outcome:** I can inspect the correct layout instead of repeatedly guessing.

**Scope:** Missing read_file paths and bounded ancestor/sibling hints.

**Out of Scope:** Recursive search, automatic substitution, and candidate content reads.

**Dependencies:** None.

**Acceptance Criteria:**

- [x] ENOENT errors retain their cause and add bounded discovery guidance with sorted sampled names.
- [x] Other errors remain unchanged and candidates are never read or substituted.

**Verification:**

- [x] tests cover missing parents, no candidates, and enumeration limits.

## Implementation Tasks

### T-001: Add shell polling guidance

**Depends on:** None

**Write scope:** internal/tool/shell.go, internal/tool/shell_test.go

**Handoff context:** Keep the recommendation stateless and response-local; preserve facts and wait semantics.

**Parallel group:** feedback

**Acceptance Criteria:**

- [x] Add failing regression tests, implement optional poll advice, run verbose focused tests.

### T-002: Clarify child wait and operation feedback

**Depends on:** None

**Write scope:** internal/session/delegation.go, delegation tests, internal/tool/subagent.go, subagent tests

**Handoff context:** Reuse durable delegation state and existing subagent facts; no new event shape.

**Parallel group:** feedback

**Acceptance Criteria:**

- [x] Add failing regression tests, improve wait and argument diagnostics, run verbose focused tests.

### T-003: Add bounded missing-path hints

**Depends on:** None

**Write scope:** internal/tool/files.go, new path hint helper/tests

**Handoff context:** Keep filesystem work bounded and retain errors.Is behavior; do not change shared readText callers.

**Parallel group:** feedback

**Acceptance Criteria:**

- [x] Add failing regression tests, implement read-specific hints, run verbose focused tests.

### T-004: Verify and independently review

**Depends on:** T-001, T-002, T-003

**Write scope:** documentation and fixes identified by checks/review

**Handoff context:** Run all Go module checks, scratch runtime exercise, and fresh independent review before PR.

**Acceptance Criteria:**

- [x] Validate this PRD with agi prd validate.
- [x] Run make fmt check test with verbose per-test output and report actual results.
- [x] Exercise changed shell/file feedback in an isolated scratch build.
- [x] Resolve independent review findings and publish a PR with evidence and coverage gaps.

```mermaid
flowchart LR
  T001[Shell guidance] --> T004[Verify and review]
  T002[Child wait feedback] --> T004
  T003[Path hints] --> T004
```

## Open Questions

None blocking. Follow-up input and expired-output retention require separate designs.

## Progress Tracking

- [x] Read project guidance and inspect session storage without loading sessions.
- [x] Collect independent evidence and select bounded changes.
- [x] Validate and independently critique this plan before implementation.
  Fresh review approved scope; required coherent refreshed child snapshots,
  truthful paused/delivered guidance, tool-local shell JSON, and bounded ReadDir.
- [x] Complete the three parallel workstreams.
- [x] Verify, independently review, and publish the pull request.
  Delivered as https://github.com/cirocosta/ev/pull/464.

### Review and runtime verification

Fresh pre-implementation review approved the scope. Independent final review found
misleading paused-delivery guidance and timing-dependent shell fixtures; both
were corrected, and a fresh follow-up review approved the resulting diff.
Paused guidance now explicitly requires new input, not merely attaching.

On macOS arm64, a scratch-built executable used isolated EV_HOME/EV_STATE paths
and disabled routines. Live Codex-backed turns exercised missing-file guidance,
an empty zero-yield poll suggesting 10000 ms, process stop, a local child wait
reporting last-observed done with SubagentFacts, and separate automatic result
delivery. Assertions inspected scratch journals, not only model summaries. Both
scratch server runs were stopped. Live timeout/unreachable/paused child paths
remain covered by deterministic tests rather than live remote experiments.

Full verification passed with
`TMPDIR=/private/tmp GOMAXPROCS=2 make GOFLAGS='-v -p=2' fmt check test`: all
three Go modules passed formatting, vet/lint, module boundaries, external SDK
consumer checks, and race tests. Opt-in browser/computer/SSH/diagram/model
evaluations were not enabled; viewer files were unchanged. No other OS runtime
claim is made. `agi prd validate` and `git diff --check` also passed.
