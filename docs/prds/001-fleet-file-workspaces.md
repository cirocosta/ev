---
status: in-progress
updated: 2026-11-08
---

# Fleet file workspaces and feed improvements

This product requirements document (PRD) proposes file editors and management
tools for files on any machine you reach, without starting or taking control
of a session. The viewer is ev's macOS app
([Viewer overview](../ev-view/README.md)). The feed shows one session
([Feed](../ev-view/feed.md)). This PRD also improves how it shows thinking,
the model's reasoning text, and activity groups: runs of tool calls and
thinking under one header row.
Read [Sessions](../sessions.md) and [Workspace](../ev-view/workspace.md) first.

A fleet is the machines you reach; a machine runs the ev server (`ev serve`).
A session is server-owned agent work that outlives clients (programs calling
the server API). At most one client controls a session; others observe.
Archiving keeps a session readable but refuses new work. A file workspace is
the editor and explorer, not a managed workspace (a Git checkout ev provisions).

## Purpose

File tabs require sessions, and saves fail when another client controls the
session or after archive. This PRD makes files independent across machines.
Requirements are proposed, not shipped; companion pages hold the detail:

- [Requirements](001-fleet-file-workspaces/requests.md)
- [Filesystem contract](001-fleet-file-workspaces/filesystem.md)
- [Core tasks](001-fleet-file-workspaces/core-tasks.md)
- [Feed tasks](001-fleet-file-workspaces/feed-tasks.md)
- [Management tasks](001-fleet-file-workspaces/management-tasks.md)
- [Feed visual-system contract](001-fleet-file-workspaces/feed.md)
- [Verification](001-fleet-file-workspaces/verification.md)

## Goals

- Give authenticated people consistent access to files the server's OS
  account can reach, through the server and viewer's file explorer.
- Save immediately while sessions run, without taking control or stopping them.
- Make missing, stale, unsupported, read-only, and uncertain states explicit.
- Preserve unsaved text through failures, navigation, reconnect, and restart.
- Support file surfaces without sessions and `ev view <file>` to open files
  in the viewer ([Launch the viewer](../ev-view/README.md#launch-the-viewer)).
  A surface is a tab in the workbench, the viewer's columns and tabs.
- Render the model's thinking text as Markdown, make feed row hierarchy
  consistent, give the sidebar's **New result** mark
  ([Attention marks](../ev-view/workspace.md#attention-marks)) its own
  attention color, and verify on a native macOS build.

## Non-goals

- Privilege escalation, raw devices, a full POSIX filesystem API, a filesystem
  mount, or a full integrated development environment.
- A trash service. Permanent deletion requires explicit confirmation.
- Automatic expansion of model-tool permissions or implicit mutation retries.
- Reloading instructions in existing sessions. `AGENTS.md` is captured once at
  creation in [instructions.rs](../../crates/ev-store/src/instructions.rs).
  Forks, independent continuations from recorded messages, inherit their
  source session's captured instructions in
  [lifecycle.rs](../../crates/ev-session/src/lifecycle.rs). File edits do not
  refresh either captured set.
- Remote testing or deployment. Verification uses a macOS development machine,
  private synthetic files, and isolated local loopback servers.

## Solution design

The filesystem authority is the server component that validates and performs
file operations. A document holds one open file's text buffer, saved
baseline, undo history, and recovery record; several views can share it.

Route every local and remote file operation through the filesystem authority
on the file's owning machine. Keep the session-rooted routes working:
`/v1/sessions/{id}/file` (read and save),
`/v1/sessions/{id}/files` (listing), and their
`/v1/sessions/{id}/skill/...` counterparts in
[routes.rs](../../crates/ev-server/src/routes.rs). A skill is a directory
containing a `SKILL.md` that a session can load.

`Surface::File` retains a session owner in
[workbench.rs](../../crates/ev-view/src/root/workbench.rs). `save_file_at` in
[files.rs](../../crates/ev-session/src/files.rs) calls `Session::action` in
[lib.rs](../../crates/ev-session/src/lib.rs), which refuses saves under another
client's control or after archive.

The proposal makes the document, not the session, own an open file's state
without adding a tab type. Define recovery keys (versioned keys for unsaved
drafts) and transaction guarantees, the rules for operation IDs, precondition
checks, and outcome reporting in [Invariants](#invariants), before independent
surfaces and management.

## Target architecture

```mermaid
flowchart LR
  Document["File surface and recovery"] -->|requests| Client["Typed filesystem client"]
  Client -->|routes to the owning machine| Server["Owning server filesystem authority"]
  Server -->|validates and mutates| Disk["Files the server OS account can reach"]
  Server -->|publishes| Events["Operation outcomes and change events"]
  Events -->|refreshes facts| Document
  Events -->|optional session notice| Session["Session surface"]
```

In this design, the typed client library defines request and result types
and routes file-surface requests to the owning server. The server validates
and applies mutations, then publishes outcomes and change events. Documents
refresh file facts from those events. Optional notices update a session's
next model context; failed notices cannot undo or mislabel committed changes.

A file's origin is its owning machine plus a namespace: ordinary machine
files or a skill location that a session records at creation. File identity
also includes a resource reference, a server-issued handle that binds the
namespace, resolved identity (such as device and inode), and path. This
distinguishes the original file from a replacement at the same path.
[Filesystem contract](001-fleet-file-workspaces/filesystem.md) defines
the handle.
A transport is how a client reaches the server: a Unix socket, TCP, or Tailscale
([Reach the server](../http-api.md#reach-the-server)). Neither transport nor
the focused session changes a file's identity.

Explicit split views share one document but keep independent selection and
scrolling. Duplicate opens focus an existing view. Sessions retain their
feed, message input, and control state; files need no synthetic session.

## Invariants

- Human filesystem authorization does not depend on whether a session is
  idle or who controls it.
- Every mutation rechecks authority, resource identity, and preconditions.
- Every mutation carries a server-issued operation ID so a client can learn
  the outcome after a lost response. Unknown effects require reconciliation
  before retry. An expired operation ID does not authorize a new request.
- Refreshes, conflicts, and external changes never replace unsaved text.
- File origin survives focus changes, reconnect, session archive, and
  transport changes.
- `ev view` records its working directory before it detaches from the
  terminal. Remote paths use the remote machine's authority.
- File watches (server notices that a file changed) invalidate cached file
  facts. They never authorize writes.
- Permanent deletion requires confirmation of the machine, path, and
  recursive scope.
- Feed updates never scroll a reader who has scrolled away from the latest
  event or change which rows the reader expanded or collapsed.

## Observability

Record operation identity, origin, phase, preconditions, certainty, duration,
and bytes, never file bodies, recovery text, or credentials. Distinguish
pending, committed, failed, and unknown states; a lost response is not failure.
Measure idle, scale, and frame behavior; builds and still images are not proof.

## APIs

The [Filesystem contract](001-fleet-file-workspaces/filesystem.md) defines
proposed `/v1/fs/...` surfaces.
[T-102](001-fleet-file-workspaces/core-tasks.md) must freeze schemas,
bounds, authority, recovery-key migration, operation-ID expiry, and minimum
metadata detection before persistence or mutation rollout.

## Security

The proposed filesystem authority builds on
[Owner identity](../http-api.md#owner-identity). Its contract must decide who
may call the server and read operation outcomes on each supported transport.
The `X-Ev-Client` request header names the caller for session control, not
authentication or filesystem permission. `execute` in
[api.rs](../../crates/ev-server/src/api.rs) reads it after authentication.

Keep OS permissions and tool approvals intact. Even local requests undergo
server validation. Keep managed workspace readiness and removal checks;
managed workspaces are not security boundaries. A pod is an isolated place
where a pod session's core tools run. Its paths resolve in its own authority,
never the host filesystem. Neither UI conventions nor same-account file
access constitute an OS sandbox.

## UX

Show machine, path, unsaved changes, save state, and unavailable-action reasons.
Retain text after failures. Route shortcuts and closing to the focused surface.

Proposed `ev view <file>` opens its target without a session. The explorer
starts where you ran the command, even if the file lies outside that directory.
Keep `ev view DIR`, which opens a session in an existing directory
([Directory sessions](../ev-view/workspace.md#directory-sessions)), working.
`directory` in [view.rs](../../crates/ev-cli/src/view.rs) rejects file operands.

## User stories

IDs T-002 to T-006 are the [Implementation tasks](#implementation-tasks).

### US-001: Retain document drafts

**Description:** Recover unsaved edits after failures and restart.

**Dependencies:** T-002.

**Acceptance criteria:** Conflicts, failed saves, navigation, and restart
retain the exact draft and its origin. Restoring never saves automatically.

**Verification:** [V-RECOVERY](001-fleet-file-workspaces/verification.md).

### US-002: Manage files on the owning machine

**Description:** Manage local and remote files under one server-owned contract.

**Dependencies:** T-002 and T-004.

**Acceptance criteria:** Operations expose confirmation, conflicts,
unsupported capabilities, partial results, and unknown outcomes. Saves do
not require taking control of an associated session.

**Verification:** [V-AUTH](001-fleet-file-workspaces/verification.md),
[V-SAVE](001-fleet-file-workspaces/verification.md),
[V-FS](001-fleet-file-workspaces/verification.md),
[V-FAILURE](001-fleet-file-workspaces/verification.md), and
[V-SCALE](001-fleet-file-workspaces/verification.md).

### US-003: Edit independently of a session

**Description:** Edit beside a session or launch a file from a shell.

**Dependencies:** T-003.

**Acceptance criteria:** Sessions keep running beside files. Files retain
their origin and drafts through source-session archive and viewer restart.
`ev view <file>` opens the file without a session; the explorer starts in
the directory where you ran the command.

**Verification:** [V-LAUNCH](001-fleet-file-workspaces/verification.md) and
[V-WORKBENCH](001-fleet-file-workspaces/verification.md).

### US-004: Read a coherent feed without losing position

**Description:** Scan thinking and activity groups without losing your place.

**Scope:** [Feed visual-system contract](001-fleet-file-workspaces/feed.md):
safe Markdown thinking, hierarchy, and **New result** color. A question is
a request from the model for your answer; the split-pane question gap is a
blank space reported after you edit an answer in a split pane.

**Dependencies:** T-005 and T-006.

**Acceptance criteria:** Thinking renders as safe Markdown, feed rows follow
one hierarchy, and **New result** has its own attention color. Copying thinking
copies its source text. Updates preserve selection, expanded and collapsed
rows, and scroll position. The split-pane question gap is fixed or documented
as unresolved.

**Verification:** [V-FEED](001-fleet-file-workspaces/verification.md),
[V-THINKING](001-fleet-file-workspaces/verification.md), and
[V-NATIVE](001-fleet-file-workspaces/verification.md).

## Implementation tasks

T-002 to T-004 run in order; T-005 runs independently; T-006 verifies both:

```mermaid
flowchart LR
  T002["T-002: Recovery and filesystem authority"] -->|enables| T003["T-003: Independent file surfaces"]
  T003 -->|enables| T004["T-004: Management and scale"]
  T004 -->|feeds into| T006["T-006: Verification"]
  T005["T-005: Feed improvements"] -->|feeds into| T006
```

### T-002: Establish recovery and filesystem authority

**Description:** Define file transactions, recovery, and session-free APIs.
Details are in [T-102 to T-105](001-fleet-file-workspaces/core-tasks.md).

**Dependencies:** None.

### T-003: Make file surfaces and launches session-independent

**Description:** Complete independent file ownership, views, and launches.
Details are in [T-106 to T-108](001-fleet-file-workspaces/core-tasks.md).

**Dependencies:** T-002.

### T-004: Complete management and scale capabilities

**Description:** Add file management, transfers, search, watches, and metadata.
Details are in [T-201 to T-206](001-fleet-file-workspaces/management-tasks.md).

**Dependencies:** T-002 and T-003.

### T-005: Complete the feed improvements

**Description:** Implement the feed contract and diagnose the question gap.
Details are in [T-109 to T-111](001-fleet-file-workspaces/feed-tasks.md).

**Dependencies:** None.

### T-006: Verify the completed scope

**Description:** Verify filesystem safety, recovery, surfaces, and feed.
Details are in [T-207](001-fleet-file-workspaces/management-tasks.md).

**Dependencies:** T-002, T-003, T-004, and T-005.
