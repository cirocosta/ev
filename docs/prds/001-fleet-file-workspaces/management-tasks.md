# File management, scale and delivery tasks

These tasks extend the core API and file surfaces. Every capability is enabled
only after its own contract, fault tests and UI state handling pass. Unsupported
operations remain explicit rather than being emulated by a shell command.

## T-201: Implement management primitives with precise effects

**Depends on:** T-102/T-104/T-105 contracts and transaction engine.

**Parallel group:** Management F, serial writer.

**Write scope:** Server/client/protocol mkdir, rename, same-origin move/copy and permanent-delete operations; operation evidence and tests.

**Read scope:** Filesystem contract, path/identity/version rules, OS rename/link semantics and durable outcomes.

**Handoff context:** User chose permanent deletion with confirmation, not trash. Same-root rename is not equivalent to cross-filesystem or cross-machine move.

**Acceptance Criteria:**

- Create-only/no-clobber is the default. Overwrite and recursive scope are explicit, separately validated request facts.
- Source and destination preconditions detect replaced names, stale versions, case collisions and unsupported target types.
- Bind each operation to an ID/request digest; status lookup resolves known results after lost responses without repeating effects.
- Recursive copy/delete report bounded progress and partial results; traversal does not follow links outside the selected semantic scope.
- Define and test cancellation at pre-publication and post-effect boundaries. Do not label partial effects "rolled back."
- Update actual API documentation and capability facts only for delivered operations.

## T-202: Expose create/rename/move/copy/delete in the explorer

**Depends on:** T-106/T-107 and T-201.

**Parallel group:** Management F, serial writer.

**Write scope:** Explorer actions/context menus, typed dialogs, progress/error UI, selection and open-buffer reconciliation.

**Read scope:** File surface identities/recovery, keyboard routing and per-operation capabilities.

**Handoff context:** Existing explorer is a lazy browser with explicit refresh, not a manager. It can show a skill/foreign origin that differs from the focused session.

**Acceptance Criteria:**

- New file/folder, rename, move, copy and delete target the visible explorer origin, never whichever session becomes focused later.
- Validate names and show owning machine/full target before mutation. Disable unsupported actions with the actual reason.
- Permanent-delete confirmation says it cannot be undone, names recursive/batch scope and is invalidated by a replaced target.
- Reconcile dirty open buffers before rename/delete/overwrite. Retain exact text and offer keep/cancel/conflict actions; never auto-save a restored buffer.
- Successful rename updates file tabs, explorer selection, preview and recovery identity without duplication.
- Keep keyboard focus and selection stable on refresh. Errors/partial completion retain the inventory and actionable results.

## T-203: Add binary and cross-origin transfer workflows

**Depends on:** T-201 and stable operation status; T-202 basic progress UI.

**Parallel group:** Transfer G, serial writer.

**Write scope:** Streaming/range content APIs, upload/download jobs, typed client cancellation, cross-origin copy/move UI and drag/drop transfer targets.

**Read scope:** Request/body bounds, authenticated authorities, version/content identity and operation evidence.

**Handoff context:** Session attachment blobs are not a general filesystem transfer API. Composer drop remains attachment; an explorer transfer requires explicit destination intent.

**Acceptance Criteria:**

- Binary and large content transfer with bounded chunks/memory, progress, checksums or equivalent content identity, cancel and status reconciliation.
- Resume only when source version/content identity and destination operation still match. Distinguish cancelled, partial, failed and unknown.
- Cross-machine copy retains separate source/destination authentication and visible machine identities.
- Cross-machine move is copy/verify plus a separately confirmed source delete; failure never loses the sole known source.
- Unsupported binary editing offers truthful preview/metadata/download, not a broken text editor.
- Closing a progress pane does not silently cancel or repeat a server operation; define explicit detach/cancel behavior.

## T-204: Make enumeration, search and invalidation complete and bounded

**Depends on:** T-105 read/stat/list, T-106 origins and T-201 mutations.

**Parallel group:** Scale H, serial writer.

**Write scope:** Directory pagination, filename/content search, change stream, client invalidation, explorer/palette integration and performance tests.

**Read scope:** Existing 2,000-entry/50,000-path picker limits, Git fallback walk, ignored/hidden semantics and reconnect behavior.

**Handoff context:** Picker inventory silently omits categories that a general file manager must represent. Do not rename the picker endpoint and claim complete enumeration.

**Acceptance Criteria:**

- Stable pagination or explicit cursor invalidation under mutation; no silent missing entries or duplicate accumulation.
- Hidden/ignored/link filters are explicit. Show unsupported types and lossless names without treating them as text files.
- Search has an explicit origin/scope, continuation, byte/result/time limits, cancellation and partial-result facts.
- Watch subscriptions are bounded; reconnect/overflow triggers rescan or stale UI, not a false "up to date."
- Watch events never overwrite dirty buffers or replace save preconditions. Coalesce invalidation and avoid render-time I/O or whole-tree scans per event.
- Palette file search works with a standalone file workspace, not only a selected session.

## T-205: Complete link, permission and metadata behavior

**Depends on:** T-102 guarantees, T-104 engine and T-201 operation rules.

**Parallel group:** Metadata I, serial writer.

**Write scope:** Stat/lstat/readlink and negotiated link/mode/timestamp operations; metadata-preserving writes and UI facts.

**Read scope:** OS permissions, ACL/xattr/ownership/hard-link behavior, symlink traversal and atomic replacement.

**Handoff context:** "Any file" means OS-user authority, not permission escalation or a claim that current atomic replacement preserves all metadata.

**Acceptance Criteria:**

- Show link versus target and distinguish follow/open from rename/delete-link behavior. Test parent/target link swaps.
- Ordinary permission changes are constrained by OS authority and explicit confirmation/target facts; privileged unsupported changes fail clearly.
- Preserve promised executable modes, timestamps, ownership, ACLs and xattrs, or refuse unsupported save modes before mutation with a precise reason.
- Detect hard links and state replacement semantics; never silently promise sibling-link preservation when using rename replacement.
- Support negotiated lossless path representation end-to-end; older UTF-8-only clients refuse unsupported names without lossy substitution.
- Special files do not cause blocking content reads or enter an ordinary editable-buffer path.

## T-206: Harden mixed-version, lifecycle and administrative boundaries

**Depends on:** T-201 through T-205 for final matrix; checks also gate each earlier release.

**Parallel group:** Compatibility J, serial writer and read-only security review.

**Write scope:** Capability negotiation, legacy adapters, auth/revocation/lifecycle tests, documentation and UI fallback.

**Read scope:** Existing transport admission, managed workspace/pod ownership, session closure and file-origin refresh.

**Handoff context:** Neither a successful connection nor a client-ID prefix proves a particular mutation is authorized. Local transport is not permission to bypass server validation.

**Acceptance Criteria:**

- Old/new client-server combinations expose exactly supported operations and retain existing session/skill workflows.
- Unauthenticated, revoked or misrouted operations cannot read/write another origin. Diagnostics reveal no secret file bodies or tokens.
- Preserve managed namespace readiness/removal and pod isolation while machine namespace follows approved OS-account authority; document their distinct semantics.
- Machine removal, endpoint replacement and session archive/close retain dirty documents and reject stale responses rather than rebinding saves.
- New APIs do not silently broaden model-tool permissions. State explicitly that OS-account code is not sandboxed by UI conventions.
- Document administrative/live-server-state hazards and unsupported metadata semantics rather than promising arbitrary safe concurrent edits.

## T-207: Run final proof and deliver small verified batches

**Depends on:** Each candidate task locally; final matrix includes T-101 through T-111 and T-201 through T-206.

**Parallel group:** Verification K; one build owner and independent read-only reviewers.

**Write scope:** Regression/fault/performance fixtures, native evidence, current-behavior docs, PR evidence and scoped commits.

**Read scope:** [Verification matrix](verification.md), request ledger, exact candidate revision and binary provenance.

**Handoff context:** Prior native proof has only three matched light pairs; strict Clippy previously stopped with ENOSPC. These do not satisfy this task's full gates.

**Acceptance Criteria:**

- Every request ledger row has a checked behavior, supported capability, explicitly bounded failure or named unresolved finding.
- Run per-test output with preserved exit codes. Local loopback origins simulate fleet routing; no remote tests or live user-file mutations.
- Run formatting, crate-boundary, strict lint and relevant package checks; expand to the workspace gate before final delivery as capacity permits. Record skips/blockers honestly.
- Perform native wide/narrow, light/dark, focused/background, split, dirty/recovery and failure-state checks using private synthetic fixtures.
- Pin before/after source, fixture overlay, binary hash, theme, dimensions, scale, folds, scroll anchor and focus; separate intermediate rejected images.
- Measure large-trace/cache, directory/search/transfer work and idle behavior. No performance claim from compilation or a single screenshot.
- Obtain fresh independent implementation review for API, persistence, file/workbench ownership and feed/cache changes; resolve findings before delivery.
- Fetch `origin/main` before each bounded batch and delivery. Inspect incoming scope, fast-forward when safe, preserve dirty work, and obtain an explicit history policy if non-fast-forward integration is needed. Never auto-stash/reset/switch branches.
- Invalidate and rerun affected review/test evidence after integration. Use small signed/sign-off `git ci` commits; confirm push scope and verify remote state. GitHub publication remains separate.

## Recommended execution waves

| Wave               | Tasks                               | Exit condition                                                                                        |
| ------------------ | ----------------------------------- | ----------------------------------------------------------------------------------------------------- |
| 0                  | T-101                               | Truthful Plan state with regression proof and independent review                                      |
| 1                  | T-102, then T-103/T-104, then T-105 | Versioned identity/recovery contract first; durable drafts and immediate saves without session claims |
| 2                  | T-106, T-107, T-108                 | Standalone and split file surfaces; exact CLI cwd propagation                                         |
| 3                  | T-201, T-202                        | Core permanent-confirmed explorer management with conflict/uncertainty handling                       |
| 4                  | T-203, T-204                        | Bounded transfer, complete enumeration/search and reconnect-safe invalidation                         |
| 5                  | T-205, T-206                        | Explicit link/metadata/path-codec support and mixed-version/security coverage                         |
| Feed lane          | T-109, T-110, T-111 after T-101     | Thinking/hierarchy/sidebar complete; question gap fixed only if reproduced                            |
| Every wave + final | T-207                               | Candidate-specific tests/review/evidence; final request ledger reconciliation                         |

Read-only contract work can run during wave 0. The feed lane is not blocked on
finishing all filesystem features: schedule a bounded feed commit between
waves, or provision a genuinely independent checkout for concurrent writing.
Do not let either lane disappear behind the larger roadmap. Do not invent
calendar estimates before the contract and extraction spikes establish size.
