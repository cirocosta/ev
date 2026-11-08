# Fleet file workspaces: core tasks

These tasks for the [Fleet file workspaces](../001-fleet-file-workspaces.md)
product requirements document (PRD) are proposed, not shipped behavior. Their
goal is to let you open, edit, and recover files across your fleet, the
machines connected to ev's macOS app, the viewer. The proposed file access
requires no agent session, the unit of agent work that the ev server owns.
Read the parent PRD and [Filesystem contract](filesystem.md) first.
[Feed tasks](feed-tasks.md) covers the separate rendering work.

A machine is a reachable host running an ev server. A file origin identifies
that machine and the filesystem namespace that resolves a path. A file
surface is a proposed independently owned editor or preview. The workbench
is the viewer's columns and tabs; read the
[Viewer overview](../../ev-view/README.md) for an introduction to the app.
Mounting a file surface means placing it in a workbench tab. The proposal
allows several mounts of one surface through explicit splits.

Give each task one writer, one person or agent that edits source. Read-only
investigation and review may overlap, but no two writers may share source
files, the Git index, or build output. Use an independent checkout for another
writer. Run the [Verification](verification.md) cases on a macOS development
machine, using local test servers rather than the real fleet.

The proposed dependencies separate contract work from recovery and server
transactions. An arrow means the target requires the source task; T-108 needs
basic mounting from T-107, not every workbench acceptance case.

```mermaid
flowchart LR
  T102["T-102: contract"] -->|recovery key| T103["T-103: draft recovery"]
  T102 -->|transaction guarantees| T104["T-104: transactions"]
  T103 -->|safe editor behavior| T105["T-105: machine APIs"]
  T104 -->|transaction engine| T105
  T103 -->|durable drafts| T106["T-106: file surfaces"]
  T105 -->|file authority| T106
  T106 -->|document ownership| T107["T-107: workbench"]
  T106 -->|standalone editor| T108["T-108: file launch"]
  T107 -->|basic mounting| T108
```

## T-102: Define filesystem authority, schemas, and guarantees

**Dependencies:** Policy and scope in the parent PRD.

**Scope:** API contracts and tests, protocol types, authenticated capability
reporting, and public design documentation.

**Context:** The [Filesystem contract](filesystem.md) defines proposed
resource, recovery, and mutation-intent semantics. T-102 must turn those
requirements into a versioned wire contract before enabling mutation handlers.
A managed workspace is a Git checkout ev provisions for a session; it is not a
security boundary. A pod is the isolated place where a pod session's core
tools run: a Kubernetes pod, a Docker container, or a directory on a machine
reached over Secure Shell (SSH). Its filesystem authority is distinct from
the machine's filesystem.

**Acceptance criteria:**

- Define origin, path, and resource identity; capability and reason fields;
  versions and preconditions; and operation-ID schemas.
- Specify additive routes, old-client behavior, and finite limits before
  enabling mutations.
- Define symlink handling, lossless path encoding, root replacement, `.git`,
  managed workspace lifecycle, and pod semantics explicitly.
- State external-writer race limits. Do not promise operating-system-level
  atomic compare-and-swap without proof.
- Define metadata and hard-link behavior, bounded operation-evidence
  retention, and uncertainty after a filesystem change commits.
- Fit extraction into the existing crate dependency graph. Add no generic
  filesystem framework or crate without a concrete boundary need.
- Obtain an independent threat-model and design critique; resolve blocking
  findings before implementation.

## T-103: Persist file drafts and report save capability

**Dependencies:** T-102's versioned origin, recovery-key, and migration
contract; inspection of existing recovery storage.

**Scope:** File-editor recovery, local persistence, capability and reason
rendering, and tests.

**Context:** `SessionView` owns a `files` field in
[session.rs](../../../crates/ev-view/src/session.rs). Its `Files` state and
`Recovery::Available` in
[session/files.rs](../../../crates/ev-view/src/session/files.rs) retain editor
state in memory, not durable file-draft recovery. Reuse the private persistence
and lease mechanisms in
[workbench_store.rs](../../../crates/ev-view/src/workbench_store.rs) where
appropriate. The lease is a file lock that reserves writes to the shared
workbench record for one viewer process; secondary viewers can still write
separate recovery files. Do not treat recovery of the composer, the viewer's
message input, as file recovery.

**Acceptance criteria:**

- Persist origin identity, path, baseline and version, exact dirty text, and
  recovery revision in private, bounded records. Never store credentials.
- Handle second-viewer leases, corrupt or oversized records, store failure,
  restart, and an offline origin.
- Never auto-save a restored draft or silently overwrite a live buffer.
  Explicit discard removes only the owned recovery record.
- Preserve typing during save: saving a snapshot cannot replace a newer draft.
- Show known denied, unsupported, or busy restrictions from legacy servers
  before offering editing or saving that cannot succeed. Label a local-only
  draft explicitly when saving is unavailable.
- Keep text safe through conflicts, unknown save outcomes, failed reloads,
  machine removal, closing, switching, and eviction.
- Reconcile known successful saves with recovery cleanup without erasing
  newer text.

## T-104: Extract session-independent filesystem transactions

**Dependencies:** T-102.

**Scope:** Low-level file transactions, operation evidence, server-owned
filesystem lifecycle, and fault-injection tests.

**Context:** `Session::save_file_at` and `replace_file_at` in
[ev-session/src/files.rs](../../../crates/ev-session/src/files.rs) coordinate
publication, check versions, preserve ordinary permissions, and append a
`file.edit` event to the session's journal, its append-only, durable record,
after replacement. Their admission and evidence still depend on a session.
The version recheck followed by rename is not atomic compare-and-swap against
arbitrary external writers.

**Acceptance criteria:**

- Own validation, staging, publication, and evidence independently of a
  session's mutex and control state.
- Preserve bounded reads, version checks, exclusive temporary files,
  supported metadata, and cleanup of uncommitted temporary state.
- Serialize participating operations by resource. Do not block unrelated
  files behind slow input or output under a session lock.
- Bind operation IDs to authenticated request identity and digest. Reject
  mismatched reuse and reconcile crashes or lost responses.
- Distinguish committed and unknown outcomes after sync, evidence, or reread
  failures. Never report rollback for a published mutation.
- Test external writers and resource replacement at each race boundary;
  document the remaining operating-system guarantees.

## T-105: Add machine file APIs and migrate human saves

**Dependencies:** T-104; T-103 before exposing the new editor behavior.

**Scope:** Protocol and client file types, server routes and capabilities,
compatibility adapters for sessions and skills, and change attribution. A
skill is a directory with a `SKILL.md` that a session can load.

**Context:** Human saves can run during an active model turn, but
`Session::save_file_at` still calls the session's `action` admission check in
[lib.rs](../../../crates/ev-session/src/lib.rs). It rejects sessions that are
stopping or have status `closed` (archived sessions), refuses sessions whose
managed workspace is not ready, and enforces the existing controller when
one is set. A controller is the client with exclusive session control; an
unclaimed session has none. The remaining work removes that authority
dependency, not a session-idleness check. Opening a skill from different
sessions must not create different durable authorities for the same file.

**Acceptance criteria:**

- Provide authenticated read, stat, list, create, replace, and patch operations
  without starting or taking control of a session.
- Make human filesystem permission independent of session control and whether
  the session is stopping or has status `closed`, while preserving saves
  during active turns.
- Revalidate operating-system permissions, target identity, and mutation
  preconditions on the server for every request.
- Represent entry types, links, and lossless names from the first listing.
  Detect metadata and hard-link hazards before replacement; preserve the
  promised semantics or refuse explicitly.
- Return stable capability and error reasons. Support legacy servers without
  pretending unavailable features work.
- Define optional session attribution and visibility in the model's next
  context. A failed session notification cannot undo or mislabel a committed
  filesystem change.
- Preserve existing routes and clients, pod isolation, and managed namespace
  lifecycle semantics.

## T-106: Extract independent file surfaces

**Dependencies:** T-103 and the core API from T-105.

**Scope:** File targets, editor and preview ownership, origin and client
refresh, and file-opening routes for Plan mode, skills, references, and the
explorer, the viewer's **Files** panel (Cmd-E by default). The panel's tabs
are rendered in
[exploring.rs](../../../crates/ev-view/src/session/exploring.rs). Plan mode
is the viewer's plan-drafting feature.

**Context:** `Surface::File { owner }` in
[workbench.rs](../../../crates/ev-view/src/root/workbench.rs) still borrows
services from a session. The `Target` and `Files` state in
[session/files.rs](../../../crates/ev-view/src/session/files.rs) also belong
to `SessionView`. Target identity includes a skill, but `FileTab` presentation
omits it; do not promote that presentation type into durable identity.

**Acceptance criteria:**

- Give each document its own buffer, baseline and version, pending operation,
  generation, preview, and recovery record.
- Use machine and resolved resource as identity, with optional source-session
  context. Replacing transport cannot change a dirty document's origin.
- Focus an existing mount on duplicate open.
- Preserve every dirty version when aliases or legacy recovery keys collide,
  including rename into an already-open target. Require reconciliation.
- Archiving or evicting a source session cannot discard an independent dirty
  file or redirect its save.
- Regression-protect Vim bindings, save, preview, search, and dirty-buffer
  replacement behavior.
- Do not create a synthetic session or message composer to host a standalone
  editor.

## T-107: Complete mixed session and file panes

**Dependencies:** T-106.

**Scope:** Shared document views, focus routing, narrow layouts, drop targets,
and workbench persistence.

**Context:** Tagged session and file tabs already exist in
[workbench.rs](../../../crates/ev-view/src/root/workbench.rs). Its
`session_projection` excludes file tabs from saved state. T-107 completes
independent file behavior rather than introducing mixed panes.

**Acceptance criteria:**

- Let explicit splits share the document buffer, undo state, and recovery
  model while retaining independent focus, selection, scrolling, and preview
  state.
- Preserve focus, dirty drafts, and tab placement through resize, movement,
  restoration, and restart. Include a session beside its own file: neither
  pane may steal the other's state or stop server work.
- Keep save, find, and Vim shortcuts routed to the focused file view through
  resize, movement, and restoration.
- Route Cmd-W, Escape, interrupt actions, and message-composer commands to the
  correct focused surface. Standalone files never take control of or
  interrupt sessions.
- Keep both surfaces and dirty drafts in a narrow layout. Do not silently
  close a surface or leave action controls offscreen.
- Distinguish file-opening drops, composer attachments, and explicit
  filesystem-transfer targets. Never infer an upload or move from a drop.

## T-108: Implement file launch with exact working-directory propagation

**Dependencies:** T-106 and basic mounting from T-107.

**Scope:** CLI parsing and helper launch, viewer launch-intent dispatch, and
explorer initialization for a standalone file surface.

**Context:** `directory` in
[view.rs](../../../crates/ev-cli/src/view.rs) canonicalizes its operand and
rejects non-directories. The supported directory-launch forms are in
[Launch the viewer](../../ev-view/README.md#launch-the-viewer); the file forms
in these criteria are proposed, not commands you can use today.

**Acceptance criteria:**

- From `/work/project`, make `ev view src/a.rs` open that file with the explorer
  at `/work/project`, without creating a session.
- From the same directory, make `ev view /tmp/note.md` open that file while
  keeping the explorer at `/work/project`.
- Capture both invocation working directory and target before detaching.
  Reconstruct neither from the viewer process's directory or file parent.
- Preserve directory launch and reserved commands. Support `--`, spaces,
  leading-dash operands, and explicit file targeting where needed to resolve
  ambiguity.
- Define missing-file creation intent, directory and file ambiguity, and
  `--resume` with a file. Opening a destination never creates it implicitly.
- Require explicit machine and working-directory authority for remote file
  launch. Never apply local `canonicalize` to remote paths.
- Return early validation failures in the CLI and actionable asynchronous
  failures in the viewer; do not hide an error after helper detachment.
