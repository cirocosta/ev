# Fleet file workspaces: management tasks

These proposed, unshipped tasks extend the [Core tasks](core-tasks.md) of the
[Fleet file workspaces](../001-fleet-file-workspaces.md) product requirements
document (PRD) with file management, scale, and verification work. They specify
how to create, rename, move, copy, delete, and transfer files across machines
without losing unsaved text or running an operation twice after a lost result.
Read the Core tasks and [Filesystem contract](filesystem.md) first.

This page uses these terms:

| Term | Meaning |
| --- | --- |
| File origin | The machine and filesystem namespace responsible for a file. |
| Machine | A reachable host running the ev server. |
| Session | A unit of agent work that the server owns and that outlives its clients. |
| Client | A caller of the server's application programming interface (API), such as the command-line interface (CLI) or the viewer. |
| Viewer | The macOS app. |
| Explorer | The viewer's directory browser. |
| Workbench | The viewer's columns and tabs. |
| Dirty buffer | A buffer containing unsaved text. |
| File surface | A proposed editor or preview that the workbench shows independently of any session. |
| Draft recovery | Proposed private storage of unsaved file drafts so you can restore them after a viewer restart; defined by [T-103](core-tasks.md). |

Enable each proposed capability only after its contract, fault tests, and
user interface (UI) state handling pass. Report unsupported operations
explicitly; do not emulate them with shell commands. The
[Requirements](requests.md) define the scope, and
[Verification](verification.md) defines the evidence needed for completion.

## Dependency flow

Core filesystem contracts precede management primitives and explorer actions.
The transaction engine proposed in [T-104](core-tasks.md) is server code that
publishes file changes and records their evidence independently of any
session.

Transfers, scale, and metadata work then flow into the final compatibility
matrix. The [Feed tasks](feed-tasks.md) change how the feed, the viewer surface
that shows one session, renders. They have their own lane and do not wait for
filesystem work.

An arrow means the target task requires the source task. A candidate is the
revision proposed as complete for a task. T-207 checks
each candidate and the final combined result.

```mermaid
flowchart TD
  Core["Core tasks: T-102 to T-108"] -->|"contracts, engine, and APIs"| Ops["T-201: primitives"]
  Core -->|file surfaces| Explorer["T-202: explorer"]
  Ops -->|operations| Explorer
  Explorer -->|progress UI| Transfer["T-203: transfers"]
  Ops -->|status| Transfer
  Ops -->|mutations| Scale["T-204: scale"]
  Core -->|origins| Scale
  Ops -->|operation rules| Metadata["T-205: metadata"]
  Core -->|guarantees and engine| Metadata
  Ops -->|operation checks| Compat["T-206: compatibility"]
  Explorer -->|UI checks| Compat
  Transfer -->|transfer checks| Compat
  Scale -->|scale checks| Compat
  Metadata -->|metadata checks| Compat
  Compat -->|combined matrix| Verify["T-207: verification"]
  Feed["Feed tasks: T-109 to T-111"] -->|independent lane| Verify
```

## T-201: Implement management primitives with precise effects

**Dependencies:** [T-102](core-tasks.md), [T-104](core-tasks.md), and
[T-105](core-tasks.md): contracts, transaction engine, and machine file APIs.

**Scope:** Add directory creation, rename, same-origin move and copy, and
permanent deletion to the server, client, and protocol. Include tests and
operation records: durable server records of each operation ID, whether
effects started, and their outcome. Apply the Filesystem contract's path,
identity, version, and durable-outcome rules.

**Context:** Permanent deletion requires confirmation; there is no trash
service. A same-root rename does not establish cross-filesystem or
cross-machine move semantics.

**Acceptance criteria:**

- Default to create-only operations that do not overwrite an existing target.
  Validate overwrite intent and recursive scope as separate request facts.
- Check source and destination preconditions for replaced names, stale
  versions, case collisions, and unsupported target types.
- Bind each operation to an ID and a request digest, a hash of the request
  payload, so the server rejects a changed payload under the same ID. Resolve
  known results by status lookup after a lost response without repeating
  effects.
- Report bounded progress and partial results for recursive copy and delete.
  Do not follow symbolic links that point outside the selected directory
  tree.
- Define publication as the step that makes a change visible in the
  filesystem. Test cancellation both before publication and after effects
  occur. Do not label partial effects as rolled back.
- Update the [HTTP API](../../http-api.md) documentation and advertised
  capabilities only for implemented operations.

## T-202: Expose file management in the explorer

**Dependencies:** [T-106](core-tasks.md), [T-107](core-tasks.md), and
T-201.

**Scope:** Add explorer actions, context menus, typed dialogs, progress and
error UI, selection handling, and open-buffer reconciliation. Apply file
identity, recovery, keyboard-routing, and per-operation capability rules.

**Acceptance criteria:**

- Target the visible explorer origin for new files and directories, rename,
  move, copy, and delete. Do not retarget when session focus changes.
- Validate names and show the responsible machine and full target path before
  mutation. Disable unsupported actions with the actual reason.
- State that permanent deletion cannot be undone. Name recursive and batch
  scope, and invalidate confirmation if the target is replaced.
- Reconcile dirty buffers before rename, delete, or overwrite. Retain exact
  text and offer keep, cancel, and conflict actions. Never auto-save a
  restored buffer.
- Update file tabs, explorer selection, preview, and recovery identity after
  a successful rename without creating duplicates.
- Keep keyboard focus and selection stable on refresh. Retain the inventory
  and actionable results after errors or partial completion.

## T-203: Add binary and cross-origin transfers

**Dependencies:** T-201 and stable operation status; T-202 progress UI.

**Scope:** Add streaming and range content APIs, upload and download jobs,
client cancellation, cross-origin copy and move UI, and drag-and-drop transfer
destinations. Apply request bounds, authentication, version and content
identity, and operation-record rules.

**Context:** Keep attachment drops in the composer, the viewer's message
input, distinct from file transfers. Require explicit destination intent for
an explorer transfer.

**Acceptance criteria:**

- Transfer binary and large content in bounded chunks with bounded memory.
  Provide progress, checksums or equivalent content identity, cancellation,
  and status reconciliation.
- Resume only when the source version or content identity and destination
  operation still match. Distinguish canceled, partial, failed, and unknown
  outcomes.
- Authenticate source and destination separately for cross-machine copy, and
  display both machine identities.
- Implement cross-machine move as copy and verification followed by separately
  confirmed source deletion. Never lose the sole known source on failure.
- Offer supported preview, metadata, or download actions when binary editing
  is unsupported, rather than opening a broken text editor.
- Define explicit detach and cancel behavior. Do not silently cancel or repeat
  a server operation when its progress pane closes.

## T-204: Bound enumeration, search, and invalidation

**Dependencies:** T-105 read, stat, and list operations; T-106 origins; T-201
mutations.

**Scope:** Add directory pagination, filename and content search, a change
stream (a filesystem watch that reports changes under a directory), client
invalidation, explorer and command palette integration, and performance
tests. The palette is the viewer's searchable command and file
launcher; read [Commands](../../ev-view/commands.md). Make hidden-file,
ignored-file, and reconnect behavior explicit.

**Context:** `list` in
[files.rs](../../../crates/ev-server/src/files.rs) caps one directory listing
at 2,000 entries. `all` caps the file list behind the palette's file search
at 50,000 paths; neither ceiling is configurable. In Git repositories, `all`
uses `git ls-files` to list tracked and nonignored untracked paths, minus
tracked paths deleted from the worktree. It includes tracked symbolic links.
Hidden directories and `node_modules` are included unless their contents are
untracked and ignored. Unsafe paths, including `.git` components, are omitted.

If `git ls-files` fails, for example outside a repository, `all` walks the
tree instead, skipping hidden directories and `node_modules`. Both this walk
and `list` omit symbolic links, special files, and `.git` entries
(case-insensitive). The walk marks results incomplete and stops a branch
when its depth exceeds 64, counting the root as depth 0. If either listing
path encounters a name not encoded in 8-bit Unicode Transformation Format
(UTF-8), the whole request fails instead of skipping that entry. This also
applies to palette file search. This is not complete filesystem enumeration.

**Acceptance criteria:**

- Paginate stably, or invalidate the cursor explicitly when mutation changes
  the inventory. Never silently omit entries or accumulate duplicates.
- Expose hidden-file, ignored-file, and link filters explicitly. Represent
  unsupported file types and names that are not valid UTF-8 without treating
  them as text files or altering the name.
- Give search an explicit origin and scope, continuation, byte and result
  limits, a time limit, cancellation, and partial-result facts.
- Bound watch subscriptions to the change stream. Trigger a rescan or mark
  the UI stale after reconnect or overflow instead of falsely reporting it
  as up to date.
- Use watch events to invalidate caches, not overwrite dirty buffers or
  replace save preconditions. Coalesce invalidation; avoid render-time I/O
  and whole-tree scans for each event.
- Make palette file search work without a selected session in a standalone
  file surface.

## T-205: Complete link, permission, and metadata behavior

**Dependencies:** T-102 guarantees, T-104 engine, and T-201 operation rules.

**Scope:** Add stat, link inspection, and link, mode, and timestamp operations
that the client and server agree on through capability negotiation (T-206).
Include metadata-preserving writes and UI facts. Account for operating
system (OS) permissions, access control lists (ACLs), extended attributes,
ownership, hard links, symbolic-link traversal, and atomic replacement.

**Context:** File access runs with the OS authority of the account that runs
the server; read the [Filesystem contract](filesystem.md). It does not
authorize permission escalation or promise to preserve every kind of
metadata.

**Acceptance criteria:**

- Show a symbolic link separately from its target. Distinguish following or
  opening it from renaming or deleting the link. Test parent and target swaps.
- Constrain ordinary permission changes to OS authority and explicit target
  confirmation. Refuse unsupported privileged changes with a precise reason.
- Preserve promised executable modes, timestamps, ownership, ACLs, and extended
  attributes, or refuse unsupported save modes before mutation.
- Detect hard links and state replacement semantics. Do not promise sibling
  hard-link preservation when publishing by rename replacement.
- Support a negotiated lossless path representation end to end. Make clients
  that support only UTF-8 refuse unsupported names without lossy substitution.
- Keep special files out of blocking content reads and ordinary editable
  buffers.

## T-206: Harden compatibility and lifecycle boundaries

**Dependencies:** T-201 through T-205 for the final
matrix. Apply these checks as gates for each earlier capability too.

**Scope:** Add capability negotiation, compatibility layers, authentication,
revocation, and lifecycle tests, documentation, and UI fallback. Include
transport admission: how the server accepts a connection on each listener
(read [Reach the server](../../http-api.md#reach-the-server)). Include origin
refresh: reconnecting to a machine replaces the transport, never a dirty
buffer's origin (read the [Filesystem contract](filesystem.md)).

**Acceptance criteria:**

- Expose exactly the operations each combination of old and new clients and
  servers supports. Retain existing session and skill workflows, where a
  skill is a directory containing instructions in `SKILL.md`.
- Reject unauthenticated, revoked, or misrouted access to another origin.
  Keep secret file bodies and tokens out of diagnostics. Do not treat the
  `X-Ev-Client` header, which only names a client, or a local connection as
  mutation authorization.
- Preserve readiness and removal rules for managed workspaces, the Git
  checkouts ev provisions from Git inputs. Preserve pod isolation, where a
  pod is an isolated place for a session's core tools to run. Document these
  namespace rules separately from machine access under the server account's
  OS authority. A managed workspace is not a security boundary.
- Retain dirty buffers after machine removal, endpoint replacement, or
  session archive. Reject stale responses rather than rebinding saves.
- Keep model-tool permissions unchanged by human file APIs. State explicitly
  that UI conventions do not sandbox code running under the same OS account.
- Document hazards of editing administrative files or live server state and
  unsupported metadata semantics. Do not promise arbitrary safe concurrent
  edits.

## T-207: Verify each capability and the complete scope

**Dependencies:** Each task for its local checks. The final matrix
covers [T-102 through T-108](core-tasks.md), [T-109](feed-tasks.md),
[T-110](feed-tasks.md), [T-111](feed-tasks.md), and
T-201 through T-206.

**Scope:** Add regression, fault, and performance fixtures, native evidence
(screenshots of the macOS viewer itself, not headless renders), and
documentation. Reconcile the Requirements against Verification using the
exact candidate revision and binary provenance, a record of the build that
produced each tested binary.

**Acceptance criteria:**

- Give every Requirements row a checked behavior, supported capability,
  explicitly bounded failure, or named unresolved finding.
- Run tests with per-test output and preserve exit codes. Simulate fleet
  routing with local loopback origins. Do not run remote tests or mutate live
  user files; use private synthetic fixtures on a macOS development machine.
- Run `make fmt`, `make check`, and `make view-test` for viewer changes, and
  `make docs-check` for documentation changes. Run `make test` as the final
  workspace gate. Record skipped checks and blockers, and do not claim a
  complete gate while any required check is unverified.
- Check native wide and narrow layouts, light and dark themes, focused and
  background states, splits, dirty buffers, recovery, and failure states.
- Capture native screenshots under the [V-NATIVE](verification.md) protocol
  in Verification, which pins the build, fixtures, and window state of each
  capture and keeps rejected captures apart from accepted evidence.
- Measure large-feed cache behavior, directory enumeration, search, transfers,
  and idle behavior. Do not infer performance from compilation or a single
  screenshot.
- Rerun the affected checks whenever the candidate revision changes.
