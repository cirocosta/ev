---
status: approved
created: 2026-10-24
updated: 2026-10-24
---

# Session-first workspace with one Git attachment

## Purpose

Deliver the smallest end-to-end version of [issue #486](https://github.com/cirocosta/ev/issues/486): start a session with an empty owned workspace, then explicitly attach one configured Git repository. Implement and verify the CLI workflow first, then expose the same operations in the viewer. The user approved implementation of this scope; unchecked criteria below remain requirements, not implemented behavior.
Current projects combine repository selection, base branch, and workspace provisioning. `create_general` already creates a private session directory; reuse or extend that mechanism where safe rather than creating a competing blank-session implementation. Existing managed Git readiness gates the entire session; attachment readiness must instead gate the resource.

## Goals

- Create an executable blank session without a project, Git configuration, or network fetch.
- Attach one independently writable Git instance at an explicit root-level name.
- Support conversational discovery, attachment, and inspection through native tools.
- Preserve source identity, pinned commit, local edits, and operation identity across retries and restart.
- Deliver CLI first and minimal viewer parity before this slice is complete.
- Retain scratch and attached data on close, with discoverable ownership and locations.

## Non-Goals

- Organizational project membership, project instructions, or memory-scope migration.
- Multiple attachments, detach, replacement, deletion, or automatic garbage collection.
- Arbitrary URL attachment, agent-managed source configuration, or arbitrary host-directory imports.
- Changing bare `ev`, legacy project creation, or explicit `--cwd` semantics.
- Migrating existing journals, directories, or repository-centric catalogs to the new model.
- COW, VM execution, OS sandboxing, multi-machine catalogs, or source-management viewer forms.

## Solution Design

### Scope and workflow

1. An explicit CLI entry point creates a blank session on the selected executing server. Its exact spelling is settled in transport/CLI design before implementation.
2. The server durably binds a logical workspace identity to an owned empty directory before allowing execution. Metadata lives outside user content where practical.
3. An authorized administrator registers a Git source through CLI-backed catalog operations. Each source has a stable ID, alias, sanitized endpoint, default branch, and revision token.
4. The user or agent discovers sources and requests one attachment, such as `api/`. The session and server are supplied by execution context for tools.
5. Policy checks the concrete request. Admission validates the approved source revision and reserves a nonexistent destination before provisioning effects.
6. The operation returns accepted/provisioning status. Scratch work continues; dependent operations must wait for ready.
7. Storage resolves and durably pins the branch commit, creates an isolated checkout, and reports its identity. The session durably binds and publishes ready.
8. Closing archives history but retains the workspace and instance. Inspection remains available for archived sessions and reports paths and retained status.
The workspace root remains the default cwd. Attachment does not move notes, replace the root, or change cwd. First iteration supports exactly one attachment slot, including a pending reservation. A second distinct attachment is rejected. A failed operation is retried using its original identity; different-source replacement is deferred. Retained failed partial allocations remain inspectable.

### Ownership and inherited sessions

One workspace has one authoritative owner. Forks and local children inherit a workspace reference, not ownership or attachment operations. They may inspect the owner projection but cannot attach, retry, or cancel; those mutations return an actionable owner-only error. Closing a nonowner does not cancel owner provisioning. Owner close accounts for active dependents before completing. Existing session-delete and bulk-delete paths must reject new-mode owners while retained resources or ownership evidence exist; deletion is deferred, not a way to erase retention records.

### Retry, cancellation, and recovery

Same operation ID and payload means observe/resume the existing operation. Changed payload under that ID conflicts. UI/CLI persist IDs; tools bind IDs to admitted invocations rather than asking the model to invent them. A duplicate conversational request with a new invocation must see the occupied slot, not allocate a second instance.
Observation never starts effects. Explicit attach retry resumes a retryable failed operation only while the owning session is live. Canceled and ready are terminal: retry returns their recorded outcome. A cancel request admitted before ready publication prevents ready publication until reconciliation; ready admitted first makes cancellation a no-op reporting ready. Cancellation does not delete a checkout. Canceled/failed reservations occupy the only slot; no replacement path is supported in this PR, and UX must explain this limitation. Archived recovery may reconcile existing effects and metadata but never start new acquisition.
Accepted operations retain a sanitized source snapshot, source revision, server identity, selected branch, and destination. Catalog edits cannot redirect them. After commit selection is synced, retry acquires that exact commit or fails; it never silently follows a newer tip or resets edits.
Client disconnect, tool observation timeout, and turn completion do not cancel accepted work. Explicit cancellation is journaled and reconciles in-progress effects without deleting uncertain storage. Close stops admission, requests cancellation, and reconciles/quiesces provisioning before archive completion; unresolved effects remain owned and visible rather than reported as safely complete.
Storage and session journals are not an atomic transaction. Persist intent before effects and reconcile operation/instance identities after crashes. Uncertain binding fences conflicting attachment mutations. Directory existence alone never establishes readiness.

## Target Architecture

- `ev-protocol`: shared catalog/workspace/operation contracts and authoritative admission/fold transitions; presentation is derived.
- `ev-store`: source catalog, workspace and instance ownership, isolated Git acquisition, storage journal, reconciliation, and inspection.
- `ev-session`: workspace creation, attachment intent/reservation, permission integration, bounded scheduling, cancellation, and session journal publication.
- `ev-server` and `ev-client`: capability discovery and shared transport for CLI, viewer, and tools.
- `ev-tools`: native tool contracts via session-bound extensions; no dependency on server implementation.
- `ev-cli`: explicit blank creation, source administration, attach/observe/inspect/cancel, and retained-resource inspection.
- `ev-view`: global blank creation and compact workspace status/attach surface using the same backend.
Prefer adapting existing `create_general` and independent-checkout machinery. Separate new owned-workspace bindings from legacy Git-specific `WorkspaceIntent`; preserve old replay and close behavior. The logical workspace identity is not its host path. Provisioning uses bounded workers outside session-state locks, initially at most one active attachment per session and a finite server-wide limit.

```mermaid
flowchart LR
    C[CLI] --> API[Shared protocol and client]
    V[Viewer] --> API
    A[Session-bound agent tools] --> O[Session owner and journal]
    API --> O
    O --> P[Permission policy]
    O --> S[Storage owner and journal]
    S --> G[Configured Git source]
    O --> W[Owned workspace and attachment projection]
```

## Invariants

- No executable blank session has an undefined or unverified workspace binding.
- Blank creation performs no Git acquisition and requires no source catalog entry.
- An attachment is not ready until storage and session publication are durably verified.
- Same-source attachments in separate sessions have independent writable Git state.
- Ready instances are never reset by retry, resume, catalog edits, or restart.
- Destinations are single root-level names (for example `api`, not `services/api`), below the owned root, nonoverlapping, and do not traverse symlinks. Nested parents are rejected before reservation to prevent parent relocation escapes. Root identity changes fence operations; unrestricted same-account root relocation is not an OS sandbox guarantee. Existing scratch content is never hidden or overwritten; concurrent destination claims cannot both succeed.
- Resource identity and ownership, not guessed paths, govern recovery and inspection.
- No close or session-delete path for the new mode removes retained data or its ownership evidence.
- Attachment-aware attach/observe/inspect operations return structured pending status until ready; clients and tools must not recommend dependent commands before ready. Partial acquisition stays outside the target until verified publication. Root file/shell work remains available; unrestricted shell access is not OS-fenced.

## Observability

Workspace inspection exposes workspace/session/server identities, root, retained status, attachment path, source ID/revision, selected branch, operation/instance identities, resolved commit when pinned, and lifecycle state. Operation observation includes a bounded sanitized phase/error and whether retry or reconciliation is required.
Report accepted, provisioning, ready, failed, cancel-requested, and canceled distinctly. A failed observation is not proof that provisioning failed. Preserve ownership evidence for unresolved effects. Logs and results omit credentials; tests verify redaction. No performance dashboard is required.

## APIs

Exact route and CLI names are design outputs, not existing interfaces. Define shared typed contracts before consumers:
- Capabilities: owned blank workspaces, configured Git attachments, maximum attachments, supported source features, and retention-only lifecycle.
- Create blank session with stable request/session identity; inspect workspace for live or archived sessions.
- List/get sources; privileged create/update/remove using expected revisions. Rename preserves identity; removal blocks new admissions without deleting existing data.
- Attach using source ID, expected source revision, branch override, explicit root-level name, and stable operation ID.
- Observe and explicitly cancel an operation; inspect retained allocation and ownership evidence.
Ready results contain attachment and instance IDs, path, and resolved commit. Pending responses contain operation identity and state, not readiness claims. Conflicts distinguish stale source, changed-payload ID reuse, occupied slot, and invalid destination. Unsupported clients/servers return actionable capability errors, not legacy fallback.
Tools are `git_sources_list`, `workspace_inspect`, `volume_attach`, and `volume_operation_get`; names may change together with protocol design. Explicit cancellation is available through CLI/backend; an agent cancellation tool is optional only if it uses the same policy. Tools cannot choose arbitrary session IDs, hosts, endpoints, shell fragments, or clone options.

## Security

Catalog configuration is privileged and separate from attachment approval. Discovery obeys catalog access control. Approval shows executing server, source ID/revision, sanitized endpoint, branch, destination, and isolated-write behavior. Denial causes no allocation, fetch, or binding. Revalidate revision at admission; changed configuration requires refresh and renewed approval where applicable. Accepted retries preserve snapshots without bypassing revoked access.
Catalog administration uses the existing server-account configuration authority; this slice adds no multi-user ACL subsystem. Removal blocks new admissions and stops further acquisition effects for accepted operations at the next safe checkpoint; ready data remains visible. Edits do not revoke accepted snapshots. Credential/access revocation can fail any remaining network effect, never redirect it. Restart and retry recheck source removal before new acquisition.
Use the executing server's credentials, never persisted URL credentials or tool arguments. No hooks or external filters run during provisioning. Preserve existing unsupported-source restrictions unless explicitly tested and documented; do not imply submodule/LFS support. Local source endpoints are rejected in this slice to avoid expanding host-path access policy.
Repository text is untrusted and cannot authorize configuration, attachments, or cleanup. Native attachment tools do not add an OS sandbox or override independent shell/network permissions. Authorization tests cover cross-session ownership and unauthorized catalog edits.

## UX

CLI is the first implementation and live verification surface. Preserve bare `ev`, `--project`, `--cwd`, and their historical ownership semantics. Add an explicit blank-session entry point, source administration, attachment, progress, inspection, and cancellation commands with actionable help and stable-ID retry guidance.
Then make global viewer New session create a blank workspace without a repository wizard. Preserve explicit legacy project actions. Show workspace root, no-volume state, attach action, source picker, destination, progress/error, and ready commit. Source configuration links to CLI instructions rather than adding management forms. Keep the root cwd unchanged.
Conversational flow: discover sources, clarify ambiguous names, propose destination, pass policy, attach, and report ready only after confirmation. Existing destination prompts for another path, never replacement. Unconfigured URLs direct the user to authorized source administration, not shell-clone bypasses.
Closing clearly states data is retained. Live and archived inspection show location, ownership, and unresolved operations. No discard button is offered.


## User Stories

```mermaid
flowchart LR
    U1[US-001 Blank workspace] --> U2[US-002 Attach]
    U2 --> U3[US-003 Recover]
    U1 --> U4[US-004 Retain on close]
    U3 --> U4
```

### US-001: Start with a blank workspace

**Description:** As a user, I want to start without repository setup so that I can work immediately.

**Context:** A user needs a scratch conversation or investigation on the selected server.

**Outcome:** The session has an empty owned root and can execute immediately after binding.

**Scope:** Explicit CLI creation, restart/resume, then global viewer creation.

**Out of Scope:** Project membership and external-directory conversion.

**Dependencies:** None.

**Acceptance Criteria:**
- [ ] No Git configuration/fetch is needed; created files survive restart; allocation/binding failure prevents execution; duplicate creation does not allocate another root.

**Verification:**
- [ ] Deterministic lifecycle/fold tests, injected allocation/publication failures, CLI integration, and viewer creation tests.

### US-002: Attach a configured repository

**Description:** As a user, I want to attach a configured repository so that I can work on code without replacing my scratch files.

**Context:** The user has scratch files and an authorized configured source.

**Outcome:** An isolated checkout is ready at the chosen path without changing cwd or notes.

**Scope:** Catalog administration, discovery, policy, attach, progress, and inspection.

**Out of Scope:** Multiple attachments and arbitrary URLs.

**Dependencies:** US-001.

**Acceptance Criteria:**
- [ ] Denial has no provisioning effects; stale source revision conflicts; invalid/colliding paths are rejected; a second slot is rejected; scratch work continues during provisioning; ready exposes a commit; two sessions do not share writes; ambiguous discovery asks rather than guesses.

**Verification:**
- [ ] Local Git fixtures, policy and path-race tests, client/server integration, tool approval tests, and CLI/viewer parity checks without paid model access.

### US-003: Recover without duplicating or losing work

**Description:** As a user, I want to safely retry interrupted provisioning so that I do not duplicate storage or lose edits.

**Context:** Provisioning has durable intent and may have partially completed effects.

**Outcome:** One owned operation reconciles to a truthful state without reset or retargeting.

**Scope:** Stable-ID retries, commit pinning, cancellation, and ownership evidence.

**Out of Scope:** Replacement and deletion.

**Dependencies:** US-002.

**Acceptance Criteria:**
- [ ] Changed-payload retries conflict; synced commits never advance on retry; ready checkout edits survive retries; disconnect does not cancel; explicit cancellation and crashes leave inspectable owned effects; directory presence alone cannot produce ready.

**Verification:**
- [ ] Failpoints before/after commit sync, allocation, materialization, storage-ready, bind, and session-ready; lost-response tests; edited-catalog and revocation tests.
- [ ] Observation never restarts effects; canceled stays canceled; cancel/ready admission races; archived inspection does not fetch; source removal before fetch, after pinning, and after ready preserves inspection and prevents new acquisition.

### US-004: Close without losing resources

**Description:** As a user, I want to close a session while retaining its resources so that I can recover valuable work.

**Context:** Scratch content, Git edits, or incomplete provisioning may be valuable.

**Outcome:** Archived inspection finds all retained resources and unresolved effects.

**Scope:** Retention-only close for the new workspace mode.

**Out of Scope:** Detach, discard, and garbage collection.

**Dependencies:** US-001, US-003.

**Acceptance Criteria:**
- [ ] Close preserves scratch, untracked files, commits, and partial owned storage; active provisioning is canceled/reconciled before completion; unresolved effects are reported; legacy cwd/project cleanup semantics do not change.

**Verification:**
- [ ] Close/provision races, archived inspection, restart tests, and legacy replay/cleanup regressions.
- [ ] Owner delete/bulk-delete rejection; fork/child before, during, and after attachment; nonowner close preserves owner operations.

## Implementation Tasks

Task waves are ordered; parallel groups are planning labels, not permission for multiple writers in one checkout.

### T-001: Define contracts and admission transitions

**Depends on:** None.

**Parallel group:** wave-1, serial.

**Write scope:** `ev-protocol`, transport contract documentation.

**Read scope:** Existing authority, lifecycle, client, and managed-store code.

**Handoff context:** Set exact wire names, lifecycle transitions, capability negotiation, cancellation, CLI spelling, and ready gating; retain legacy wire interpretation.

**Acceptance Criteria:**
- [ ] Contracts cover US-001-004, authorize concrete effects, and have authoritative admission/replay tests.

### T-002: Implement owned workspace, catalog, and Git operation

**Depends on:** T-001.

**Parallel group:** wave-2, serial.

**Write scope:** `ev-store`, `ev-session`, session-bound tool assembly, focused tests.

**Read scope:** Protocol contracts, existing catalog/provisioner, permission and discovery integration.

**Handoff context:** Reuse general-directory and isolated-checkout mechanisms where safe; keep legacy binding behavior separate. Bound concurrency and retain recovery evidence.

**Acceptance Criteria:**
- [ ] Lifecycle, policy, path-race, pinned retry, cancellation, close-retention, and crash-boundary tests pass; no source effects run under session-state locks.

### T-003: Deliver CLI and conversational workflow

**Depends on:** T-002.

**Parallel group:** wave-3, serial.

**Write scope:** `ev-server`, `ev-client`, `ev-cli`, `ev-tools`, tool assembly, integration tests, CLI/API guides.

**Read scope:** Contracts and lifecycle/storage tests.

**Handoff context:** All consumers use the same backend; persist caller operation IDs and surface unsupported capabilities without fallback.

**Acceptance Criteria:**
- [ ] Local fixture demonstration covers blank creation, source CRUD, agent-tool discovery/attach/observe, CLI cancellation, lost response, archived inspection, and unchanged legacy entry points.

### T-004: Add minimal viewer parity and review

**Depends on:** T-003.

**Parallel group:** wave-4, serial.

**Write scope:** `ev-view`, viewer/user guides, integration fixtures; review fixes within preceding scopes.

**Read scope:** CLI integration evidence and shared client APIs.

**Handoff context:** No source-management forms or project redesign. Use CLI-proven backend and display retained state truthfully.

**Acceptance Criteria:**
- [ ] Viewer demonstrates US-001-004 surfaces; independent review findings resolved; relevant crate tests, `make check test`, viewer checks/tests, and `make docs-check` pass or have explicit environment blockers. Real GUI behavior is verified separately from headless tests.

```mermaid
flowchart LR
    T1[T-001 Contracts] --> T2[T-002 Ownership and lifecycle]
    T2 --> T3[T-003 CLI and tools]
    T3 --> T4[T-004 Viewer and review]
```

## Approved Decisions and Remaining Design

- CLI-first defines implementation order; minimal viewer parity is required in the same PR. CLI-only delivery does not satisfy this scope.
- Bare `ev` remains unchanged; blank owned sessions use an explicit entry point. Legacy project and `--cwd` behavior remains unchanged.
- Reject local-path Git sources, including `file://` endpoints, in this slice.
- Full revisioned source CRUD is included; source removal blocks acquisition but retains existing ownership and data.
- Close retains scratch, attachments, and partial allocations. Inspection is included; detach, replacement, deletion, and garbage collection are excluded.
- T-001 must settle exact API/CLI spelling and finite server-wide provisioning limit; these must not change the ownership or permission requirements above.

## Progress Tracking

- 2026-10-24: Created draft for user review. CLI-first ordering and retention-only close reflect user decisions. No implementation started. Independent critique incorporated owner/delete protection, inherited-session authority, terminal cancellation, source-removal semantics, and bounded pending guarantees.
- 2026-10-24: User approved implementation and the decisions above. Initial architecture inspection completed at `1bcf8e99c7b78749521c6ac8af5da9bf3923cb49`; implementation and acceptance verification remain outstanding. Existing general sessions and legacy managed Git bindings are not evidence that the new ownership or attachment requirements are met.
- 2026-10-24: T-004 viewer surfaces implemented over CLI-proven APIs: global blank creation, configured-source selection and destination, explicit inspect/observe/retry/cancel, durable frozen operation intents, pending/ready commit projection, owner-only mutations and retained archive/close wording. Explicit legacy project/cwd flows remain. `make check`, viewer build and 1,441 viewer tests passed (one ignored); headless checks are not live GUI evidence. Full workspace attempts stopped on unclassified install/CLI/MCP/client/session/storage fixture failures; detailed commands and errors are recorded in draft PR #500. Independent review, live isolated GUI verification, wider gate completion and outstanding adversarial/crash acceptance checks remain; no acceptance wave is declared complete.
