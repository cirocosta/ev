# Fleet file workspaces: verification

The gates for [Fleet file workspaces](../001-fleet-file-workspaces.md) are
proposed, not shipped. That product requirements document (PRD) covers
machine file access, independent file surfaces, and remaining feed work in
the viewer, ev's macOS desktop app ([Viewer overview](../../ev-view/README.md)).
Each section with a `V-` ID defines a gate: the cases and evidence a task must
produce before acceptance, not tests that already pass.
Read the [Filesystem contract](filesystem.md) first. Use a macOS development
machine, private synthetic files, local loopback servers, and isolated state.
Never test mutations against real machines or personal files.

An origin identifies the machine and filesystem namespace that owns a file.
A machine is a reachable host running the ev server. A session is one unit
of agent work owned by the server. A file surface is a viewer pane for an
editable document, separate from a session pane.

Publication makes a filesystem change visible, such as renaming a staged
write. Under the proposal, a server-issued operation ID identifies one
mutation so a retry matches its first attempt.

## Evidence classes

Each kind of evidence proves only part of a claim. Report results at the
strength their evidence supports.

- Source inspection establishes a code path, not live behavior.
- A regression test that fails before a fix and passes afterward establishes
  the selected case, not every viewer state or platform.
- Headless layout tests run without a native window. They establish geometry
  for tested cases, not native fonts, painted ellipsis, or frame performance.
- Local loopback tests establish origin and routing behavior locally, not
  remote deployment or Linux runtime semantics. Mark untested platforms
  `UNVERIFIED`.
- Test and capture evidence applies only to the revision under review (the
  candidate revision). Revalidate affected evidence when that revision changes.
- A truncated path collection, or a filesystem watch that overflowed or
  disconnected, does not prove that a file is absent.

## V-AUTH: Origin and access

- Trusted local and authenticated loopback connections.
- Missing or wrong credentials, and a server revoking an advertised operation.
- Two machines with identical displayed paths.
- Endpoint replacement and root or path replacement.
- Traversal and encoding ambiguity.
- Symlink and parent-directory swaps.
- Managed workspace readiness and removal. A managed workspace is a Git
  checkout ev provisions for a session.
- Pod versus host file authority: the account and execution environment
  whose permissions govern file access. A pod is the isolated place where a
  pod session's core tools run, not the server's host filesystem.

Every application programming interface (API) effect must remain inside its
synthetic fixture scope. Verify source and destination machine identities
independently for transfers. In the proposal, each machine has one file
authority: the operating system (OS) account that runs its server
([Filesystem contract](filesystem.md)). The viewer's file explorer would then
browse that machine's files; its starting working directory would determine
where browsing starts, not grant access. Current browsing uses session-scoped
routes for session directories and captured skills (directories with a
`SKILL.md` that a session can load) in
[routes.rs](../../../crates/ev-server/src/routes.rs). Paths stay inside the
selected root, enforced by `safe_parts` and `open` in
[ev-server/src/files.rs](../../../crates/ev-server/src/files.rs). Do not claim
to sandbox processes running under the same OS account.

## V-SAVE: Immediate saves, concurrency, and metadata

Exactly one client, a caller of the server API, controls a session at a time;
other clients observe. Taking control gives a client that role.

- Save a skill file and a managed workspace file while the associated session
  runs, without taking control or stopping it.
- Save from a standalone file surface with no session.
- Open one skill file from two sessions; prove shared origin and conflicts.
- Race two viewers' saves, an agent tool call, and an external writer on a file.
- Detect changed content, identical-byte replacement, replaced inodes or
  paths, and stale destinations.
- Preserve later typing during save; acknowledge only the saved snapshot.
- Exercise denied, read-only, special-file, too-large, and
  unsupported-encoding cases before presenting misleading controls.
- Prove ordinary modes and promised metadata, or refuse unsupported cases
  before publication.
- State exactly what a save guarantees when an external writer changes the
  file between the version check and the rename. Do not equate a process
  mutex with OS-wide compare-and-swap (CAS).

## V-FAILURE: Effect certainty and operation evidence

Inject faults at each boundary:

- Before staging, during writing, before publication, and after publication.
- During file and directory synchronization to durable storage.
- While recording the outcome and while returning the response.

Restart the isolated server before and after publication, file and directory
synchronization, and durable outcome recording. Test operation ID reuse with
equal and changed payloads, retention expiry, duplicate requests, destination
collisions, partial recursive operations, and cancellation.

Never repeat an operation known to have succeeded. Retry one known to have
had no effect only as [Filesystem contract](filesystem.md) allows. An unknown
outcome stays unknown until reconciled; a client timeout is not permission
to retry. Session attribution is an optional record linking a change to a
session. If recording it fails, do not relabel a committed filesystem write
as rolled back.

## V-RECOVERY: User text survives

The workbench is the viewer's columns and tabs. Its private `workbench.json`
record stores layout, references, and unsent messages. A lease is the lock on
the adjacent `lease` file that allows only one viewer process to write the
record; see [workbench_store.rs](../../../crates/ev-view/src/workbench_store.rs)
and [T-103](core-tasks.md). Each transition must preserve the user's text:

| Transition | Required result |
| --- | --- |
| Save conflict, denied, unsupported, or unknown | Retain the exact draft with actionable state |
| Failed reload | Preserve the existing draft and baseline |
| Navigate, close, move, merge, or evict | Guard dirty text or require an explicit recoverable action |
| Viewer crash or restart | Restore exact text and origin from a private recovery record |
| Offline or removed machine | Recover locally; never save to another origin |
| Two viewers | Handle lease conflicts; neither silently erases the other's record |
| Corrupt or oversized record, or store failure | Bound the failure; do not crash or falsely report saved text |
| Successful older snapshot | Retain recovery for newer typing |
| Explicit restore or discard | Make no automatic remote mutation; affect only the owned record |

Include Unicode, multiline content, empty files, unsaved new files, large
drafts at the supported bound, and failed persistence. Diagnostics and
captures must not leak recovery contents or credentials. **Copy draft** is a
fallback, not a test pass; its control is in
[session/files.rs](../../../crates/ev-view/src/session/files.rs).

## V-FS: Explorer and operation matrix

For create, directory creation, rename, move, copy, patch, and delete, test:

- Success and missing parents.
- Existing destinations, no-clobber defaults, and explicit overwrite.
- Replaced sources and permission changes.
- Dirty open buffers and concurrent readers or writers.
- Stale listings and partial batches.
- Lost responses and unknown operation status.
- Case-only renames, Unicode, and non-UTF-8 paths in the lossless path
  encodings the server advertises.
- Symlinks versus targets, and hard links.
- Access-control lists, extended attributes, and mode limits.
- Unsupported special file types.

Permanent-delete confirmation must show the machine, full target, and
recursive scope, and invalidate on replacement. Cross-machine move must prove
destination content before a separately confirmed source deletion. No trash
subsystem is required.

## V-SCALE: Large trees, search, transfer, and watches

- Exercise more than one directory page. Test the current `MAX_ENTRIES`
  ceiling of 2,000 entries per directory listing and `MAX_PATHS` ceiling of
  50,000 collected paths, including truncation indicators, in
  [ev-server/src/files.rs](../../../crates/ev-server/src/files.rs).
- Mutate between pages; test invalidated cursors and hidden, ignored, and
  link filters without silent omissions.
- Exercise huge and deep trees and unsupported entries without unbounded
  recursion or viewer allocation.
- Test bounded text and content search, partial results, cancellation,
  timeout, and continuation.
- Test binary and large-file range and streaming transfer, checksums, resume
  identity, cancellation, and memory limits.
- Test slow or offline transfers, staging cleanup, and uncertain publication.
- Test watch overflow, reconnect, rescan, coalesced events, and dirty-buffer
  protection.
- Check idle viewer and server behavior: no repeated reads, scans, or
  render-time input and output without a trigger.

Choose concrete traversal-time, memory, and transfer-throughput budgets in
[T-204](management-tasks.md). Measure the same workload and build profile,
and record results. Do not raise budgets to hide a regression.

## V-LAUNCH: File launch and working directory

[T-108](core-tasks.md) proposes file launch. The `ev view FILE` form is
unsupported: `directory` in [view.rs](../../../crates/ev-cli/src/view.rs)
rejects file operands. Test launch from a working directory distinct from
the viewer process's:

- Relative files, absolute files inside that directory, and absolute files
  outside it. The explorer must start at the captured invocation directory
  while the editor opens the explicit target.
- Spaces, `--`, leading dashes, files named like `ev view` subcommands (such
  as `open` or `settings`), and symlinks.
- Missing targets, directories, existing native viewer reuse, asynchronous
  failure, and mixed remote profiles. A remote is a saved server profile.

Assert no session creation or model request for a standalone file launch.
Keep `ev view DIR [--resume ID]` working. A remote relative target must use an
explicit remote working directory, never local filesystem canonicalization
or the viewer process's working directory. Support lossless paths or refuse
them explicitly; do not silently replace path bytes.

## V-WORKBENCH: Independent file and session surfaces

Verify the remaining surface and restoration requirements in
[T-106 and T-107](core-tasks.md):

- Open a session beside its own file and a file from another machine.
- Move, split, merge, resize, open in the background, close, and restore.
  Retain origin, draft, cursor, selection, preview, and independent focus.
- Share document buffers across explicit splits while keeping each view's
  selection and scroll position independent.
- Route Cmd-W, Escape, save, find, vim commands, tab cycling, palette context,
  composer focus, and interrupt to the focused surface. The composer is the
  viewer's message input.
- Retain both surfaces and dirty drafts in narrow layouts without hidden
  action controls.
- Distinguish file-open drops from composer attachments and explicit remote
  upload or copy targets. Never move or upload implicitly.
- Preserve state across restart. Sessions must survive closed panes; dirty
  files must remain recoverable after their source sessions are archived.

## V-FEED and V-THINKING: Feed layout and thinking blocks

These cases verify [T-109, T-110, and T-111](feed-tasks.md). Apply every
remaining criterion in the [Feed visual-system contract](feed.md). The feed
is the viewer surface that shows one session.

- Layout at local pane widths: aligned columns for peer rows; ownership
  steps of 20 px (logical pixels), the indent showing which group or child
  session owns a row; body insets (padding inside content blocks); right-edge
  containment; and hanging indents (wrapped text aligned with the text after
  a marker).
- Presentation: hierarchy, typography, and local disclosure controls.
- Raw-evidence surfaces, such as shell output (the feed's display of a
  process's output): compare consistent filled and unfilled treatments with
  identical native fixtures before choosing a shared treatment.

Thinking is the model's reasoning text shown in the feed.

- Content: every supported Markdown block, exact source copy, and independent
  parent and child selection.
- Lifecycle: append, completion, interruption, truncation, and disclosure
  persistence.
- Cache work: bound cache lifetime and large-trace work; do not reparse
  unchanged thinking during unrelated updates.
- Safety: opening formatted thinking must not fetch remote images or render
  rich source implicitly.
- Scrolling: changes to text layout must not turn automatic following of the
  latest row back on. **Jump to latest** stays one-shot; its tooltip is in
  [pane.rs](../../../crates/ev-view/src/session/pane.rs).

The **New result** status on a session row signals a completed turn that
this viewer has not shown yet; `Seen::unread` tracks this in
[attention.rs](../../../crates/ev-view/src/attention.rs). `session_status` in
[rows.rs](../../../crates/ev-view/src/root/rows.rs) colors `Mark::Unread` with
`theme::accent()`; [T-111](feed-tasks.md) proposes `theme::attention()`. Verify
the new color without changing the colors of other row statuses.

[T-111](feed-tasks.md) tracks extra blank space in a split pane after you edit
your answer to a question the session asked (session status `question`).
Change behavior only after a natural reproduction fails in a regression
test. Otherwise, record the gap as unresolved; do not mask it with bottom
alignment or forced refreshes. Test two-pane cached layout, text edits, focus,
the next question, and removal of the dictation bar. A forced redraw does not
prove the reported transition works.

## V-NATIVE: Capture protocol

Use private native app bundles, isolated state, and synthetic fixtures, not
personal windows. Arrange desktop access before tests take focus or move the
pointer. Use identical fixtures and an unchanged renderer for paired captures.

Record the revision, source changes, executable and fixture hashes, scene,
theme, dimensions in points, pixel scale, disclosure states, scroll anchor,
focus, and hover. After replacing binaries, re-sign private bundles and verify
signatures before launch. Label rejected captures separately from accepted ones.

Capture primary states wide and light, and critical states narrow and dark.
Include active and background panes, save failures, recovery, file and session
splits, and command-line working-directory behavior. Check actual native
fonts and painted ellipsis. A few still images do not prove performance or
the full matrix. Preserve comparison evidence until review does not need it;
never clean another session's managed workspace or personal files.

## Runner commands and gates

Read [Contributing](../../../CONTRIBUTING.md) for build prerequisites and
private server setup. Run narrow tests from the repository root, then expand.
Keep per-test output and runner exit status attached to each invocation. The
gates in [Makefile](../../../Makefile) are separate targets:

```sh
make check test view-check view-test
make docs-check
```

The viewer gates include component packages; a viewer-only Cargo test is not
a substitute. Inspect target setup before selecting extra feature flags.
Report skips and platform, environment, or filesystem-specific fixture failures
separately. Headless tests and cross-compilation do not prove native behavior.
