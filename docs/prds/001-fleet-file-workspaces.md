---
status: ready
created: 2026-10-29
updated: 2026-10-29
---

# Fleet file workspaces and remaining feed improvements

## Purpose

Propose reliable fleet file management without AI-session ownership, and finish the earlier feed work.
This is planned behavior, not shipped API documentation. Baseline: `ee7bf2459cefff2b5f9cf89fdfd1ad29dc021a54`.

Companions: [requests](001-fleet-file-workspaces/requests.md), [filesystem contract](001-fleet-file-workspaces/filesystem.md), [identity batch](001-fleet-file-workspaces/identity.md), [core tasks](001-fleet-file-workspaces/core-tasks.md),
[management tasks](001-fleet-file-workspaces/management-tasks.md), [feed design](001-fleet-file-workspaces/feed.md), [verification](001-fleet-file-workspaces/verification.md).
These define the work; the native checklist tracks execution.

## Goals

- Give authenticated humans consistent EVServe/explorer access to the server OS account's filesystem.
- Save immediately while sessions run, without claiming or stopping them.
- Make missing, stale, unsupported, read-only and uncertain states explicit.
- Preserve unsaved text through failures, navigation, reconnect and restart.
- Support independent file surfaces beside sessions and `ev view <file>`.
- Complete Markdown thinking, feed hierarchy, sidebar and native evidence work.

## Non-Goals

- Privilege escalation, raw devices, a full POSIX API, FUSE mount or full IDE.
- A trash service: the user chose confirmed permanent deletion.
- Automatic model-tool permission expansion or implicit mutation retries.
- Retroactive replacement of instructions already read by an in-flight model.
- Remote testing or deployment: execution checks for this work run on this Mac.

## Solution Design

Separate filesystem, document and session ownership; use server authority locally and remotely.
Preserve session/skill adapters. Sequence Plan correctness, identity contract, recovery/transactions, surfaces and management.
Schedule the feed lane independently after the Plan checkpoint.

## Target Architecture

```mermaid
flowchart LR
  CLI[CLI launch intent] --> Workbench[Session and file workbench]
  Workbench --> Session[Session surface]
  Workbench --> Document[File surface and recovery]
  Document --> Client[Typed filesystem client]
  Client --> Server[Owning EVServe filesystem authority]
  Server --> Disk[OS-user filesystem]
  Server --> Events[Operation evidence and invalidation]
  Events --> Document
  Events --> Session
```

File identity is machine + resolved resource, not endpoint/focused session; cwd only chooses navigation.
Explicit split mounts share buffer/baseline/undo/recovery, with independent selection/scroll; duplicate opens focus an existing mount.
Sessions own transcript/composer/control. No fake session hosts files.

## Invariants

1. A Plan destination is not proof that a document exists.
1. Human filesystem authorization does not depend on session idleness/control.
1. Every mutation rechecks authority, resource identity and preconditions.
1. Unknown effects are reconciled before retry; an expired ID is not a new request.
1. Refresh, conflicts and external changes never replace dirty text.
1. File origin survives focus, reconnect, session closure and transport changes.
1. CLI cwd is captured before detach; remote paths use remote authority.
1. Watches invalidate caches; they never authorize writes.
1. Permanent deletion requires explicit machine/path/recursive-scope confirmation.
1. Feed updates preserve paused reading and disclosure choices.

## Observability

Record identity, origin, phase, precondition, certainty, duration and bytes; never bodies/recovery text/credentials.
Expose pending/committed/failed/unknown states. Measure idle, scale and frames; compilation is not performance proof.

## APIs

The companion defines proposed `/v1/fs/...` surfaces. T-102 freezes schemas, bounds, authority and minimum metadata detection before rollout.
Later capabilities add operations, not retroactive safety. Proposed routes are not existing behavior.

## Security

Trusted Unix, bearer and owner-device admission establish the server-owner domain; `X-Ev-Client` is attribution only.
Admitted owner clients share operation records. Token rotation preserves domain identity; T-102 verifies each transport.
Keep OS permissions/tool approvals intact. No same-account sandbox claim or local-path policy bypass.

## UX

Show origin, dirty/save state and reasons; retain recoverable text. Focus routes shortcuts and close actions.
Verified Plan drafts stay editable after off; missing drafts are not links.
`ev view <file>` opens its target with explorer at invocation cwd, including outside-cwd files; preserve directory launch.

## User Stories

### US-001: Trust document state and retain edits

**Description:** As a human editor, I want truthful document/save state so that my edits remain safe.

**Context:** A reserved Plan path yielded 404; busy skill saves yielded 409.

**Outcome:** The UI distinguishes existence, permission, capability and unsaved text.

**Scope:** Plan availability, reason facts, durable recovery and immediate saves.

**Out of Scope:** Changing in-flight instructions or silently replaying saves.

**Dependencies:** T-001, T-002.

**Acceptance Criteria:**

- [ ] Missing plans are not links; busy saves work under OS permissions; conflicts/restarts retain exact drafts.

**Verification:**

- [ ] Run V-PLAN, V-SAVE and V-RECOVERY.

### US-002: Manage files on the owning machine

**Description:** As a fleet user, I want server-owned file management so that local and remote operations behave consistently.

**Context:** Current APIs are session-rooted and lack management operations.

**Outcome:** Hosts expose one negotiated operation and failure contract.

**Scope:** Account-wide file management, search, transfer, invalidation and metadata capabilities.

**Out of Scope:** Privilege escalation, silent overwrites, trash or blind retries.

**Dependencies:** T-002, T-004.

**Acceptance Criteria:**

- [ ] Every operation checks authority/preconditions and exposes confirmation, partial and unknown outcomes honestly.

**Verification:**

- [ ] Run V-AUTH, V-FS, V-FAILURE and V-SCALE with isolated local servers.

### US-003: Work beside a session or start with a file

**Description:** As an ev user, I want independent file panes so that I can edit beside a session or launch directly from a shell.

**Context:** File mode currently replaces the owning session's center.

**Outcome:** File/session surfaces retain origin, focus and recoverable drafts.

**Scope:** File tabs, splits, move/close/restore and CLI cwd propagation.

**Out of Scope:** Fake editor sessions or implicit attachment/upload drops.

**Dependencies:** T-003.

**Acceptance Criteria:**

- [ ] Target and explorer cwd are independent; sessions continue; dirty close/restart is recoverable.

**Verification:**

- [ ] Run V-LAUNCH and V-WORKBENCH, including native narrow layouts.

### US-004: Read a coherent feed without losing position

**Description:** As a feed reader, I want consistent hierarchy and formatted thinking so that I can scan activity without losing my place.

**Context:** The audit identified alignment, surface, type and disclosure inconsistencies.

**Outcome:** Roles, ownership and navigation are visually coherent.

**Scope:** Remaining feed/sidebar findings, safe Markdown thinking, question diagnosis and native proof.

**Out of Scope:** Forced tailscroll, speculative gap masking or full-proof claims from three image pairs.

**Dependencies:** T-005, T-006.

**Acceptance Criteria:**

- [ ] Every ledger item has evidence or a named unresolved state; copy and paused reading survive changes.

**Verification:**

- [ ] Run V-FEED, V-THINKING and V-NATIVE.

## Implementation Tasks

```mermaid
flowchart LR
  T001[T-001] --> T003[T-003]
  T002[T-002] --> T003 --> T004[T-004] --> T006[T-006]
  T001 --> T005[T-005] --> T006
```

### T-001: Restore truthful Plan document state

**Depends on:** None

**Parallel group:** One source writer; independent read-only review.

**Write scope:** Viewer availability and tests; detailed task T-101.

**Read scope:** Planning fold/context, file reads, editor and pane invalidation.

**Handoff context:** Preserve the two failing regressions; do not create empty plans.

**Acceptance Criteria:**

- [ ] Missing/verified/failed states and neutral off notice pass without breaking existing drafts.

### T-002: Establish identity, recovery and filesystem authority

**Depends on:** None

**Parallel group:** Serial API/recovery writer; read-only contract critique may overlap T-001.

**Write scope:** T-102 contract, then T-103 recovery and T-104/T-105 engine/API/adapters.

**Read scope:** Authentication, ownership, versioned saves, persistence and audit semantics.

**Handoff context:** Freeze recovery keys/owner-domain identity before persistence; user chose immediate saves.

**Acceptance Criteria:**

- [ ] Versioned human writes and durable recovery work without session claims; unresolved IDs never re-execute blindly.

### T-003: Introduce independent file workspaces and launches

**Depends on:** T-001, T-002

**Parallel group:** Serial viewer/CLI writer; shared-target builds serialized.

**Write scope:** File surfaces, workbench identity/focus and CLI routing; T-106 through T-108.

**Read scope:** Native editor, recovery, tabs and pane measurement.

**Handoff context:** Share one document model across explicit mounts; capture invocation cwd exactly.

**Acceptance Criteria:**

- [ ] Standalone launch and same-session/file split pass, with directory-launch compatibility.

### T-004: Complete management and scale capabilities

**Depends on:** T-002, T-003

**Parallel group:** Serial operation-by-operation writer with independent review.

**Write scope:** Management, transfer/search/watch, links and metadata; T-201 through T-206.

**Read scope:** Resource/precondition identity, operation evidence and platform behavior.

**Handoff context:** Permanent delete needs confirmation; cross-machine move is not atomic rename.

**Acceptance Criteria:**

- [ ] Each operation passes its matrix or is explicitly unsupported; minimum safety precedes every rollout.

### T-005: Finish the feed visual-system lane

**Depends on:** T-001

**Parallel group:** Serial feed writer; independent native comparison and critique.

**Write scope:** Thinking, hierarchy, surfaces, sidebar and question reproduction; T-109 through T-111.

**Read scope:** Ledger, selection/caches, folding, scroll anchors and native evidence.

**Handoff context:** Preserve shipped modes, agent/count behavior and Question status.

**Acceptance Criteria:**

- [ ] Finding-specific feed criteria pass; the gap is fixed only from a failing reproduction or remains named unresolved.

### T-006: Verify and deliver bounded batches

**Depends on:** T-001, T-002, T-003, T-004, T-005

**Parallel group:** Stable checkout review; one build/source owner.

**Write scope:** Tests, current-behavior docs and evidence; T-207.

**Read scope:** Exact candidate revisions, contracts, fallback and recovery records.

**Handoff context:** Fetch/integrate main before batches/delivery; invalidate affected evidence after integration.

**Acceptance Criteria:**

- [ ] Checks/review/provenance pass or name gaps; signed commits and scoped push/publication approval remain separate.

## Open Questions

Ready for phased execution, not filesystem rollout. T-102 must prove authority, recovery-key migration,
bounded ID expiry and metadata/race guarantees before persistence/mutations; new policy conflicts return to the user.

## Progress Tracking

- 2026-10-29: Created and independently critiqued; five contract/dependency gaps resolved in this plan.
- 2026-10-29: User chose OS-user access, immediate saves and confirmed permanent delete; requested frequent main integration.
- 2026-10-29: Plan fix `830208fa`, main integration `3278ec3d`: 128 selected viewer tests and strict Clippy pass; native layout unverified.
- 2026-10-29: Identity foundation `2420360a`: 496 package tests pass, 5 ignored, 1 process-metrics test skipped after stalls; no filesystem rollout.
