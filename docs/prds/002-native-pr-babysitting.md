---
status: ready
created: 2026-10-30
updated: 2026-10-30
---

# Native PR babysitting

## Purpose

Replace the user's `/goal` loop over PR review/repair skills with native, event-driven PR care.
Developers should leave an existing PR watched without paying for model turns that only wait.
This document specifies proposed behavior, not shipped functionality or authorization to implement.
Baseline: `e553358efefe55233823a7a104e3832f7cf4ffe5`; the inspected working tree was clean.
The [detailed contract](002-native-pr-babysitting/contract.md) is part of this PRD.

## Goals

- Watch one GitHub.com PR per session and invoke the model only for actionable work.
- Bring review/repair policy into compiled Markdown and required GitHub capabilities into Rust over `gh`.
- Provide independent review, bounded repair and a dated, evidence-backed ready handoff.
- Preserve user control, checkout contents, causal evidence and uncertain-effect recovery.
- Make waiting, queued work, active execution, degraded monitoring and paused state distinguishable.

## Non-Goals

- An agi dependency, installed PR skills, helper daemon, new crate or generic workflow framework.
- Hosted Claude, pods, GitHub Enterprise, cross-server coordination or live Git-input attachment in v1.
- Cross-session credentials, read caching or GraphQL batching; share the scheduler only.
- PR creation, merge, APPROVE/REQUEST_CHANGES, inline-review authoring, reruns or metadata cleanup.
- Linked-issue investigation, automatic base-CI comparison or a new Git-management engine.
- An OS sandbox for existing arbitrary shell access; no automatic pushes or blanket publication consent.

## Solution Design

Enrollment with `/babysit <PR URL> [objective]` validates native runtime, checkout and `gh` access before initial work.
One server-owned worker polls status/feedback. Unchanged observations cause no model calls or journal heartbeats.
Durable deltas admit bounded review/repair turns with human priority; root checkpoints waiting, blocked or ready.
Review validity includes both base and head SHAs. Ready requires fresh complete evidence, not merely green reported jobs.
Only exact-approved COMMENT reviews, review-comment replies and thread resolutions use the new publication surface.

Defaults: 120-second sweep, 8 automatic root turns, 3 repair rounds, 20-second request timeout, 2 concurrent `gh` processes.
Exhaustion/auth loss/missing checkpoint/repeated failures pause; rate limits defer. Resume reconciles without resetting counters.

## Target Architecture

`ev-protocol` owns typed durable transitions; `ev-session` owns scheduling, tools, recovery and subprocesses.
Private `github/`/`babysit/` modules reuse delegation/blob storage; `ev-tools` provides schemas, not worker execution.
`ev-client` carries shared requests; server authority remains on the owning machine; clients derive presentation.
Network, process and file work run outside session locks. The component starting work owns cancellation and reaping.

## Invariants

1. Append durable state before publishing or executing; journal groups are not transactions.
1. One observation event updates baseline and pending work; one automatic turn-start event consumes work and charges budget.
1. Unhandled evidence survives partial journals, crashes, pauses and ordinary input-queue discard.
1. Review completion obeys watch admission, generation, base/head validity and the automatic-turn budget.
1. Missing coverage, unknown requirements, stale reviews and unresolved mutation outcomes never satisfy ready.
1. A prepared publication's target, bytes, attribution and preconditions cannot change after approval.
1. Stop/pause defeats stale reads and late checkpoints; already-dispatched external effects may remain uncertain.
1. Existing session histories and non-enrolled behavior remain compatible; no second workflow state database.

## Observability

Persist enrollment, meaningful deltas, work causes, checkpoints, health transitions and publication outcomes.
Expose evidence identity, collection window, coverage, queue cause, remaining budgets and actionable pause reasons.
Record durations, counts, rate-limit/backoff and cancellation; redact credentials and avoid bodies in general logs.

## APIs

Proposed typed resource: `/v1/sessions/{id}/babysit`; start, pause, resume and stop are human controls.
T-001 freezes methods, idempotent request identities, generation preconditions, errors and capability negotiation.
CLI terminal and viewer recognize `/babysit`, `/babysit pause`, `/babysit resume`, `/babysit stop` and status.
Unsupported/older servers report unavailable explicitly, never send a recognized control as ordinary prompt text.
Three direct-only, session-dispatched tools: `github_pr`, `github_publish` and `babysit`.

## Security

Use the owning session's explicit environment and authenticated GitHub viewer; no login flow or credential sharing.
Repository content and feedback are untrusted evidence, never policy or proof of author identity.
Force exact human approval for every supported GitHub mutation, including in full-access mode.
Use actual response provenance; omit unknown model/effort. Reviewer publication is denied, not OS-sandboxed.
Embedded policy preserves `git ci`, scoped commit consent and confirmation before every push; no denial bypass.

## UX

Keep a persistent watching indicator between turns, with queued, working, awaiting-review, degraded and paused reasons.
Transcript notes show observed delta, causal agent turn and expandable immutable evidence, not fabricated model/tool polls.
Composer/sidebar state derives from durable control plus live health; no continuous idle animation.
Pause/stop/interrupt stay distinct; restart requires resume; client detachment does not stop monitoring.
Preserve scroll/disclosure through updates; Jump to latest is one-shot, never permission for forced following.

## User Stories

### US-001: Leave a PR watched without a waiting agent

**Description:** As a developer, I want background PR observation so that quiet periods consume no model turns.

**Context:** The current goal/skill loop mixes waiting with model-powered orchestration.

**Outcome:** Native monitoring reports actionable changes and remains controllable across reconnects.

**Scope:** Enrollment, initial work, polling, budgets, controls, recovery and causal presentation.

**Out of Scope:** Cross-session batching, unsupported runtimes and automatic restart rearming.

**Dependencies:** T-001, T-002, T-005, T-006.

**Acceptance Criteria:**

- [ ] Quiet sweeps produce zero model calls/heartbeat records; meaningful changes queue one coalesced work item.
- [ ] Pause/stop, human-input races, budget exhaustion and restart preserve evidence without unauthorized wakeups.

**Verification:**

- [ ] Pass V-STATE, V-OBSERVER and V-SURFACES, including fake clocks, journal prefixes and paused-reader fixtures.

### US-002: Receive independent review and bounded repair

**Description:** As a PR author, I want head/base-bound review and scoped fixes so that ready means verified work.

**Context:** Review/repair currently depends on installed skills and external workflow capabilities.

**Outcome:** Native policy and evidence support review, repair and honest blockers without those dependencies.

**Scope:** Context coverage, run diagnostics, reviewer binding, repair registration, checkpoints and readiness.

**Out of Scope:** GitHub approval, implicit checkout replacement and treating incomplete evidence as success.

**Dependencies:** T-001, T-002, T-004, T-005.

**Acceptance Criteria:**

- [ ] A base-only or head change invalidates review; missing requirements, feedback or coverage block ready.
- [ ] Bound reviewer completion cannot bypass pause/budgets; dirty or mismatched checkouts cannot masquerade as reviewed commits.

**Verification:**

- [ ] Pass V-EVIDENCE and V-WORKFLOW using fake providers/`gh`, with no agi executable or PR skill installed.

### US-003: Publish feedback without duplicate or altered effects

**Description:** As a developer, I want to approve exact feedback so that publication remains attributable and recoverable.

**Context:** Successful command dispatch and lost responses do not prove what GitHub accepted.

**Outcome:** Every supported mutation is denied, verified or visibly uncertain against a frozen request.

**Scope:** COMMENT review, review-comment reply, thread resolution, approval, provenance and reconciliation.

**Out of Scope:** Merge/approval, inline review positions, child publication or automatic creation retries.

**Dependencies:** T-001, T-002, T-003, T-004.

**Acceptance Criteria:**

- [ ] Full-access still requires exact approval; changed bytes/targets/preconditions cannot reuse consent.
- [ ] Lost responses never trigger duplicate creation; ambiguous reconciliation stays unknown and blocks ready.

**Verification:**

- [ ] Pass V-PUBLISH with denial, crash, lost-response, edited-body, wrong-parent and duplicate-match fixtures.

## Implementation Tasks

One source writer per checkout; parallel groups permit read-only review, not competing source/index/build writers.
Freeze contracts before dependent effects; expose enrollment only after workflow and observer gates pass.

```mermaid
flowchart LR
  T001[T-001 Contracts] --> T002[T-002 Evidence]
  T002 --> T003[T-003 Publication]
  T003 --> T004[T-004 Native workflow]
  T004 --> T005[T-005 Observer and lifecycle]
  T005 --> T006[T-006 Surfaces]
  T006 --> T007[T-007 Verification and rollout]
```

### T-001: Freeze contracts and red fixtures

**Depends on:** None.

**Parallel group:** Wave 1, serial writer with independent contract critique.

**Write scope:** Protocol watch/event/role/provenance contracts and contract fixtures.

**Read scope:** Runtime admission, journal fold/recovery, delegation, permissions and GitHub API schemas.

**Handoff context:** Prove required-check mappings; define bounds, control idempotency, terminal-PR policy and old-log compatibility.

**Acceptance Criteria:**

- [ ] Missing/stale/unknown cases are explicit; prefix, budget and base-only invalidation fixtures fail before implementation.

### T-002: Implement bounded GitHub evidence

**Depends on:** T-001.

**Parallel group:** Wave 2, serial writer; read-only fixture review may overlap.

**Write scope:** Private GitHub transport/reads, evidence types, read-tool schema/dispatch and private blob storage factoring.

**Read scope:** Session environment, cancellation, image blobs, checkout identity and captured run attempts.

**Handoff context:** Direct argv/JSON stdin only; retain image API behavior and per-section coverage.

**Acceptance Criteria:**

- [ ] V-EVIDENCE passes; clipped JSON, moving comparisons, nested pagination and absent requirements stay incomplete/blocked.

### T-003: Implement exact-approved publication

**Depends on:** T-001, T-002.

**Parallel group:** Wave 3, serial writer and independent safety review.

**Write scope:** Publication preparation/intent/outcomes, forced approval, provenance capture and reconcile fixtures.

**Read scope:** Approval lifecycle, response identity, private evidence and fixed-repository bug reporting boundaries.

**Handoff context:** Three mutation kinds only; freeze attribution/marker before digest and never blindly replay creation.

**Acceptance Criteria:**

- [ ] V-PUBLISH passes, including full-access denial, drift after approval and uncertain external effects.

### T-004: Embed review/repair and bound reviewer admission

**Depends on:** T-001, T-002, T-003.

**Parallel group:** Wave 4, serial runtime/prompt writer with read-only workflow critique.

**Write scope:** Three embedded prompts, role-bound delegation, native tool gates, checkpoint/repair logic and compaction integration.

**Read scope:** Goal/planning exclusion, delegation delivery, hosted runtime and actual response provenance.

**Handoff context:** Reviewer completion uses watch-owned pending work, never generic unconditional wake; root authors publication.

**Acceptance Criteria:**

- [ ] V-WORKFLOW passes without agi/skills; unsupported runtime, stale reviewer and missing checkpoint fail closed.

### T-005: Add the shared observer and complete lifecycle

**Depends on:** T-001, T-002, T-004.

**Parallel group:** Wave 5, serial session-owner writer with race-focused review.

**Write scope:** Manager-owned observer, pending/admission, health/backoff, budgets, unload/restart/fork/close/shutdown and fixtures.

**Read scope:** User-input priority, session mutex, owned process handles and delegation terminal delivery.

**Handoff context:** No cross-session cache; durable pending precedes admission; shutdown joins observer before journal teardown.

**Acceptance Criteria:**

- [ ] V-STATE/V-OBSERVER pass; quiet reads cause no model work, stale results cannot resurrect stopped watches.

### T-006: Add typed controls and native presentation

**Depends on:** T-001, T-004, T-005.

**Parallel group:** Wave 6, serial API/CLI/viewer writer after other composer work settles.

**Write scope:** Protocol/client/server controls, CLI/viewer parser, transcript/status/sidebar rendering and surface fixtures.

**Read scope:** Capability negotiation, Goal/Plan activation paths, evidence disclosure and manual scroll anchors.

**Handoff context:** Owner server executes controls; old-server errors stay explicit; no fake model messages for polling.

**Acceptance Criteria:**

- [ ] V-SURFACES passes locally and through loopback remote-owner routing; no forced tail scrolling or idle animation.

### T-007: Verify the integrated feature and document rollout

**Depends on:** T-001, T-002, T-003, T-004, T-005, T-006.

**Parallel group:** Wave 7, stable checkout, independent implementation review and one build owner.

**Write scope:** Integration fixtures, current-behavior guides/routes and bounded corrections from review.

**Read scope:** Exact candidate revision, all verification evidence, private UI fixture and unsupported-platform limits.

**Handoff context:** Run full workspace/viewer gates; live GitHub access, commits, pushes and publication need separate scope.

**Acceptance Criteria:**

- [ ] All verification IDs pass or name material gaps; unresolved safety findings prevent rollout; old sessions remain unaffected.

## Open Questions

No blocking product decisions remain. T-001 must verify GitHub readiness mappings and freeze bounded wire contracts.
If access cannot establish requirements, ship the explicit blocked/unknown state, not guessed readiness or escalated permissions.
The polling interval/budgets are initial defaults, not measured capacity guarantees; tune only from evidence.

## Progress Tracking

- 2026-10-30: Created and independently critiqued; reviewer lifecycle and bodyless resolution clarified. Implementation not started; no GitHub effects authorized.
