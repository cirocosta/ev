# Core implementation tasks

Every task uses one source writer. Read-only investigation/review may overlap;
source, Git index and shared build output may not have competing writers.
"Parallel group" identifies dependency independence, not permission to write
this checkout concurrently. Start another writer only in an explicitly
provisioned independent checkout. All verification executes on this Mac.

## T-101: Fix Plan destination versus document availability

**Depends on:** None; start from the two existing failing regressions.

**Parallel group:** Correctness A, serial writer.

**Write scope:** `ev-view/src/session/{planning,following,composing}.rs`, `session.rs`, `composer.rs`, affected tests.

**Read scope:** Protocol planning fold/context, client file reads, native editor and pane invalidation.

**Handoff context:** The current path is reserved on any planning event; no file is created. Existing drafts must remain accessible after off. Regression command currently has 5 passes/2 intended failures; remove the unused test import during the fix.

**Acceptance Criteria:**

- Render a document link only after an owning-session read confirms availability.
- Show unchecked/checking/missing/available/failed distinctly; non-404 failures are not "not created."
- Off notice is neutral. Do not create empty files, clear retained paths or change model mode routing.
- Probe after replay, live planning/turn completion and relevant workspace lifecycle changes; not per historical event, status frame or render.
- Coalesce to one in-flight read plus a pending refresh. Reject stale results on reset/client replacement, including reset and replay completion in one batch.
- Recheck recovers external creation/deletion. A superseded 404 cannot briefly replace newer state.
- Keep ordinary editor opening and dirty-buffer protection. Native split geometry and reading anchors stay stable.

## T-102: Freeze filesystem authority, schemas and guarantees

**Depends on:** User policy decisions recorded in the main PRD.

**Parallel group:** Contract B; read-only review can overlap T-101.

**Write scope:** API contract/tests, proposed protocol types, authenticated capabilities and public design documentation.

**Read scope:** Server authentication/admission, route limits, session/pod ownership, current file primitives, client/recovery behavior.

**Handoff context:** Whole OS-user filesystem, immediate saves and confirmed permanent deletion are settled. No folder allowlist or trash subsystem is requested. Existing client IDs are attribution, not an authentication grant. T-102A identity foundation is local commit `2420360a`; the remaining resource/recovery/intent contract is not frozen.

**Acceptance Criteria:**

- Freeze origin/path/resource identity, capability/reason fields, version/precondition and operation-ID schemas.
- Define additive routes, old-client behavior and finite bounds before mutation handlers are enabled.
- Specify symlink/path-codec, root replacement, `.git`, managed workspace and pod semantics explicitly.
- State external-writer race limits honestly; do not promise OS-level atomic compare-and-swap without proof.
- Define metadata/hard-link behavior, operation evidence retention and post-commit uncertainty.
- Review extraction placement in the existing crate graph; reuse existing primitives and add no generic filesystem framework or crate without a concrete boundary need.
- Obtain independent threat-model/design critique; resolve blocking findings.

## T-103: Persist file drafts and make save capability truthful

**Depends on:** T-102's minimum versioned origin/recovery-key and migration contract; existing recovery-store inspection.

**Parallel group:** Correctness A, after T-101 in this checkout.

**Write scope:** File editor host/recovery state, local persistence integration, capability/reason rendering and tests.

**Read scope:** Existing `session/files.rs`, workbench persistence, composer recovery leases and native editor snapshots.

**Handoff context:** Current close guards retain in-memory buffers only. `Recovery::Available` is not crash recovery. Preserve these mechanisms rather than replacing them wholesale.

**Acceptance Criteria:**

- Persist origin identity, path, baseline/version, exact dirty text and recovery revision in private bounded records; never store credentials.
- Handle second-viewer leases, corrupt/oversized records, store failure, restart and offline origin.
- Restoring a draft never auto-saves or silently overwrites a live buffer. Explicit discard removes only the owned recovery record.
- Preserve typing during save; successful snapshot save does not replace a newer draft.
- Show known denied/unsupported/busy legacy restrictions before misleading editable/save affordances. Allow an explicitly labeled local draft where saving is unavailable.
- Keep text safe on conflict, unknown save outcome, failed reload, machine removal and close/switch/eviction.
- Reconcile known successful saves with recovery cleanup without erasing newer text.

## T-104: Extract session-independent filesystem transactions

**Depends on:** T-102.

**Parallel group:** API B, serial writer.

**Write scope:** Existing low-level file transaction primitives, operation evidence service, server-owned filesystem lifecycle, fault tests.

**Read scope:** `ev-session/src/files.rs`, append/durability boundaries, authentication and OS descriptor-relative operations.

**Handoff context:** Current saves preserve ordinary modes and recheck versions, but use a global human-save mutex and append `file.edit` after rename. They are not externally atomic CAS and lack durable operation-status lookup.

**Acceptance Criteria:**

- Own validation/staging/publication/evidence independently of an AI session mutex/control state.
- Preserve bounded reads, version checks, exclusive temporary files, supported metadata and cleanup of uncommitted temporary state.
- Serialize participating operations by resource without blocking unrelated files behind slow I/O under a session lock.
- Bind operation IDs to authenticated request identity/digest; reject mismatched reuse and reconcile crash/lost responses.
- Define committed versus unknown outcomes and recovery after fsync, evidence or reread failure. Never report rollback for a published mutation.
- Test external writers and resource replacement at each race boundary; document remaining OS guarantees.

## T-105: Add machine file APIs and migrate human saves

**Depends on:** T-104; T-103 before exposing the new editor behavior.

**Parallel group:** API B, serial writer.

**Write scope:** Protocol/client file types, server routes/handlers/capabilities, session/skill compatibility adapters and change attribution.

**Read scope:** Full OS-user scope decisions, existing session action/idle checks and context preparation.

**Handoff context:** A skill opened from different sessions must not become different durable file authority. Do not simply remove the idle `if` while retaining other session-control dependencies.

**Acceptance Criteria:**

- Authenticated read/stat/list and create/replace/patch work without starting or claiming a session.
- Skills and workspace files save immediately while associated sessions run; session closure is not the human filesystem permission model.
- Server revalidates OS permissions, target identity and preconditions for every mutation.
- Represent entry types, links and lossless names honestly from the first listing. Detect metadata/hard-link hazards before replacement; preserve or refuse explicitly.
- Return stable capability/error reasons; legacy servers remain supported without pretending unavailable features work.
- Define optional session attribution and next-context visibility. A filesystem commit cannot be undone or mislabeled merely because a session notification fails.
- Preserve existing routes/wire clients, pod isolation and managed namespace lifecycle semantics.

## T-106: Extract independent file surfaces

**Depends on:** T-103 and T-105 core API.

**Parallel group:** Viewer C, serial writer.

**Write scope:** File target/document surface, editor/preview ownership, origin/client refresh and existing Plan/skill/reference/explorer open routing.

**Read scope:** `SessionView::Files`, current target generation, dirty guards, file tabs and `FileEditor` events.

**Handoff context:** Current file identity includes machine/session/skill; `FileTab` presentation omits skill and must not become the identity key. A session currently owns one buffer.

**Acceptance Criteria:**

- File surface owns one document buffer, baseline/version, pending operation, generation, focus, preview and recovery record.
- Resource identity is machine/resource, with optional source-session context; transport is replaceable.
- Duplicate opens focus an existing mount; explicit splits share one document buffer/undo/recovery model with independent view selection/scroll.
- Alias/legacy recovery-key collisions preserve every dirty version for explicit reconciliation, including rename into an already-open target.
- Closing/evicting a source session does not discard an independent dirty file or redirect its save.
- Existing vim/save/preview/search and dirty-replacement behavior remain regression-protected.
- Do not create a synthetic session or composer to host a standalone editor.

## T-107: Mount mixed session/file panes

**Depends on:** T-106.

**Parallel group:** Viewer C, serial writer.

**Write scope:** Workbench tagged identities, tabs, split/move/merge, palette context, focus, close/eviction and persistence.

**Read scope:** Existing session-only workbench geometry and pane measurement; file recovery.

**Handoff context:** One session key currently has one mount; opening its file replaces its center. Independent file mounts are necessary for the requested side-by-side view.

**Acceptance Criteria:**

- Open a session and its own file beside each other; neither pane steals the other's state or stops server work.
- Retain independent focus, scrolling, save/find/vim shortcuts and tabs across resize/move/restore.
- Cmd-W/Escape/interrupt/composer commands target the correct focused surface. Standalone files never claim or interrupt sessions.
- Narrow fallback retains both surfaces and dirty drafts; no silent close or offscreen action controls.
- Distinguish open-file drops, composer attachments and explicit filesystem transfer targets; no implicit upload/move.

## T-108: Implement file launch with exact cwd propagation

**Depends on:** T-106 and basic T-107 mounting.

**Parallel group:** CLI D, serial writer in this checkout.

**Write scope:** `ev-cli` view parsing/helper launch, viewer launch-intent dispatch and file-workspace explorer initialization.

**Read scope:** Existing `ev view DIR [--resume ID]`, native open forwarding and remote profile resolution.

**Handoff context:** CLI currently canonicalizes an operand as a directory, creates/resumes a session and rejects files. Helper detach can hide late errors.

**Acceptance Criteria:**

- `cd /work/project; ev view src/a.rs` opens that file and explorer `/work/project`, without creating a session.
- `ev view /tmp/note.md` from that cwd opens `/tmp/note.md` while explorer still starts at `/work/project`.
- Capture both cwd and target before detach; do not reconstruct either from viewer process cwd or file parent.
- Preserve directory launch and reserved commands. Support `--`, spaces, leading-dash operands and explicit file targeting for ambiguity.
- Define missing-file create intent, directory/file ambiguity and `--resume` with a file; never create a missing file just by opening a destination.
- Remote file launch needs explicit machine/cwd authority. Do not apply local `canonicalize` to remote paths.
- Return early validation failures in CLI and actionable asynchronous viewer failures; no invisible detached error.

## T-109: Render thinking as safe, cached Markdown

**Depends on:** T-101 checkpoint; independent of API B.

**Parallel group:** Feed E, serial writer.

**Write scope:** Thinking content/cache/rendering, safe document helpers where needed, selection/copy and tests.

**Read scope:** Existing immutable message cache, parent/child keys, streaming Markdown, folding and reading anchors.

**Handoff context:** Current thinking remains selectable plain text. A key-only message cache assumes immutable source and is not sufficient.

**Acceptance Criteria:**

- Meet the complete [thinking contract](feed.md#thinking-markdown) for formatting, cache lifecycle, exact source recovery and resource safety.
- Preserve independent parent/child selection, fold choice and paused-reader position through growth/end/interruption/truncation.
- Prove closed traces do not reparse on unrelated updates; bound large-trace work and avoid remote resource loading.

## T-110: Normalize feed hierarchy and evidence surfaces

**Depends on:** T-109 and native raw-surface decision; geometry design review before edits.

**Parallel group:** Feed E, serial writer.

**Write scope:** Shared activity headers, call/detail geometry, child/diff/test continuations, role typography and local disclosures.

**Read scope:** [Feed design](feed.md), existing fixtures, plan-step alignment and prior capture records.

**Handoff context:** Raw fill is an A/B choice, not a decided removal. Existing semantic diff fills, user bubbles, decision surfaces and authored fences have different roles.

**Acceptance Criteria:**

- All H/C/T/B findings have explicit implemented or rejected dispositions with evidence.
- Peer columns, 20-point ownership steps, body insets and right edges match the coordinate contract.
- Pending/completed edits and three/four-call transitions preserve columns and folding policy.
- Apply role typography and meaningful metadata contrast; neutralize local disclosures without recoloring navigation or mode cues.

## T-111: Finish sidebar intent and investigate the real question gap

**Depends on:** Stable feed geometry; source-only sidebar fix can be isolated earlier.

**Parallel group:** Feed E, serial writer.

**Write scope:** Original unread/New result sidebar behavior and bounded split-question regression/fix only if reproduced.

**Read scope:** `root/rows.rs`, attention precedence/aggregation, cached pane/dictation/question transitions.

**Handoff context:** Question dot removal/blue label is already `ee7bf245`. New result remains orange. The gap has not reproduced; existing footer characterization is not a fix.

**Acceptance Criteria:**

- Remove the unread dot while retaining its reserved slot; make New result attention-blue without regressing Question/approval/failure/offline precedence.
- Exercise actual mixed/split surfaces, long-to-short edits, next question, focus, dictation-bar removal and natural frame scheduling.
- Preserve a failing reproduction before any gap fix. If not reproduced, keep it explicitly unresolved; do not bottom-align over the cause.
