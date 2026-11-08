# Fleet file workspaces: requirements

This page lists the proposed, unshipped requirements of the
[Fleet file workspaces](../001-fleet-file-workspaces.md) product requirements
document (PRD). The requirements cover file management through the ev server,
recovery of unsaved file text, and improvements to the feed, the view of one
session's activity in the viewer (the ev macOS app). Read the parent PRD first.
Each table row gives a stable ID, the requirement, and a completion gate: the
check that shows the requirement is met. IDs never change, so the numbering has
gaps. The access and editing rules apply to every row.

## Access and editing requirements

These rules use the following terms:

- **Machine**: a reachable host running the server.
- **Session**: one unit of agent work that the server owns, independent of
  connected clients.
- **Client**: anything that calls the server, such as the command-line interface
  (CLI) or the viewer.
- **Control**: only one client can control a session at a time; the others
  observe.
- **Workbench**: the viewer's columns and tabs.
- **File surface**: a tab or pane that shows a file, distinct from a session's
  feed.
- **Explorer**: the viewer's file browser, which lists a directory tree on one
  machine.

Apply these access and editing requirements:

- Human filesystem operations use the operating-system account that runs the
  server, subject to that account's permissions. The explorer's starting
  directory is not an access boundary.
- Human saves take effect immediately when accepted, including while a session
  runs. Saving must not require taking control, pausing, or stopping a session.
- Permanent deletion requires confirmation of the machine, full target, and
  recursive scope. Do not provide a trash service. If a different object
  replaces the confirmed target at the same path, the server must refuse the
  deletion instead of removing the new object.
- A session's feed and a file, including a file opened from that session, must
  remain usable side by side, with independent focus and recoverable unsaved
  text.
- Opening a file with the proposed `ev view <file>` form opens its editor and
  starts the explorer at the invocation's working directory, not necessarily
  the file's parent. File launch must not create an agent session. Read
  [Launch the viewer](../../ev-view/README.md#launch-the-viewer) for the
  supported launch forms.

The [Filesystem contract](filesystem.md) defines proposed authority,
operations, concurrency, path handling, metadata guarantees, and exclusions.
An origin binds a file to its server and filesystem namespace; a pathname alone
does not identify a file across machines. A version identifies the loaded
baseline for conflict checks. An operation ID identifies a mutation request and
its outcome so a lost response does not cause a blind retry.

## Feed and sidebar requirements

The H, C, T, B, and G codes identify hierarchy and alignment, color, typography,
evidence-surface, and layout-gap findings in the
[Feed visual-system contract](feed.md).

The rows below use these terms:

- **Tool call**: one use of a capability offered to the model.
- **Activity group**: a run of tool calls and thinking under one header row.
- **Child session**: a session started by the `subagent` tool.
- **Disclosure**: the control that expands or collapses a row.
- **Mark**: the icon or status indicator beside a row's title.
- **Approval**: a person's yes or no on one pending tool call.
- **Question**: a prompt from the model that you answer in the viewer's message
  input.
- **Evidence**: the output a tool call returns, such as file text or shell
  output.
- **Evidence surface**: the frame that shows evidence.
- **Rail**: the thin vertical line at an evidence surface's left edge.
- **Narrative**: the model's prose replies in the feed, as opposed to tool-call
  details and code.

Requirements that preserve existing behavior still need regression coverage as
rendering changes.

A native check runs the real macOS viewer and inspects what it paints. Headless
tests run the interface against a test platform without a native window. They
can check geometry but do not establish native fonts or painted output; read
[What headless tests prove][tests] in Testing.

[tests]: ../../ev-gui/testing.md#what-headless-tests-prove-and-what-they-do-not

**New result** is a status label on a session row in the sidebar, the viewer's
activity list of sessions across machines (read
[Workspace](../../ev-view/workspace.md#attention-marks)). It marks unseen
output from a root session, a session with no parent. The `mark` function in
[attention.rs](../../../crates/ev-view/src/attention.rs) determines whether a
result is unread. The `session_status` function in
[rows.rs](../../../crates/ev-view/src/root/rows.rs) colors the label with
`theme::accent()` for `Mark::Unread`. R-25 changes only that label's color to
`theme::attention()`, the viewer's blue for items that need the reader, defined
in [theme.rs](../../../crates/ev-view-ui/src/theme.rs).

| ID | Requirement | Completion gate |
| --- | --- | --- |
| R-14 | Inventory feed states systematically. | Complete a fixture and state inventory, and record the disposition of every H, C, T, B, and G finding in the Feed visual-system contract. |
| R-15 | Align peer disclosure, mark, and title columns while distinguishing group members from their group (H1). | Geometry tests cover tool calls, thinking, activity groups, and lifecycle transitions, preserving consistent mark slots. |
| R-16 | Keep the header columns of a file-edit tool call row stable, and indent its details relative to the row that owns them. | Pending and completed edit transitions keep the header and diff disclosure aligned. |
| R-17 | Distinguish a child session's narrative from the nesting of its activity groups (H4). | Verify the 20 px ownership step (the indent that marks content owned by a row) and right-edge containment from the Feed visual-system contract. |
| R-18 | Use role-based font sizes and readable metadata (T1 and T2). | Native checks distinguish narrative, detail, and code roles without progressively shrinking or fading child content. |
| R-19 | Reserve blue for navigation rather than local disclosure controls (C3). | Audit local disclosure controls while preserving deliberate question and mode cues. |
| R-20 | Apply a coherent policy to rails, backgrounds, and evidence surfaces (B1 and B2). | Compare filled and unfilled raw-evidence surfaces natively with matched fixtures, then apply one content-role policy. |
| R-21 | Render visible thinking as Markdown (T3). | Verify safe block rendering, content-aware caching, exact source copy, independent selection, growth, and finalization. |
| R-22 | Preserve which rows start collapsed or expanded (default folding), and keep the reader's scroll position when they have scrolled away from the newest output (a paused reader). | Regressions cover append, completion, reflow, parent and child content, and a one-time jump to the newest output without forcing future scrolling. |
| R-23 | Diagnose the blank gap reported after editing a split-pane question answer (G1). | Reproduce with two panes, cached question state, natural frame scheduling, text edits, focus changes, next-question changes, and dictation-bar removal. Require a failing reproduction before a causal fix. |
| R-25 | Make **New result** attention-blue, independently of question styling. | Use `theme::attention()` for the unread label while preserving the order in which approval, question, and unread marks win, and the marks that a collapsed parent row shows for its hidden children. |
| R-26 | Verify native appearance across the required state matrix. | Satisfy the native capture gates in [Verification](verification.md), including wide and narrow panes, light and dark appearances, and a record of the source revision, any additional source changes, and executable hash behind each capture. |
| R-27 | Verify affected behavior with the relevant checks and independent review. | Satisfy [Verification](verification.md) for the implementation candidate; report incomplete gates and platform limits separately from passes. |

## Draft and save requirements

Draft recovery must retain unsaved file text and its origin, not merely the
message input. The viewer's `Store` in
[workbench_store.rs](../../../crates/ev-view/src/workbench_store.rs) provides
local persistence infrastructure; file recovery still needs the gates here.

A skill is a directory with a `SKILL.md` file that a session can load. Saves of
session files and skill files share `Session::save_file_at` in
[ev-session/src/files.rs](../../../crates/ev-session/src/files.rs). It calls
`Session::action` in [lib.rs](../../../crates/ev-session/src/lib.rs), which
refuses a save when another client controls the session or the session is
archived. A save is also refused while another save of the same session is in
progress. The access rules and R-33 require saves without taking control of a
session.

| ID | Requirement | Completion gate |
| --- | --- | --- |
| R-33 | Offer truthful save capabilities for skill files, including while a session runs. | Support immediate versioned human saves without taking control or stopping the session; explain denied or unsupported operations before implying a save is possible. |
| R-34 | Recover file buffers durably rather than relying on copying the draft. | Restore exact draft text, baseline, and origin after restart; retain text after conflicts and failures, and never save recovered text automatically. |

## Filesystem and workbench requirements

The file routes in
[routes.rs](../../../crates/ev-server/src/routes.rs) are scoped to a session:
they address a session's files and files from skills in its catalog, the list
of skills available to that session. The proposed application programming
interface (API) addresses files by machine, so it must also serve files without
a session and advertise each operation before the viewer offers it.

A file tab is a `Surface::File` in
[workbench.rs](../../../crates/ev-view/src/root/workbench.rs). Its only field is
the owning session's `owner` key, so each session has at most one file surface.
The editor lifecycle in
[session/files.rs](../../../crates/ev-view/src/session/files.rs) keeps one
target and one editor per session view, bound to the originating session.

The directory-launch parser in
[view.rs](../../../crates/ev-cli/src/view.rs) rejects non-directory targets.
R-41 and R-42 require an additive file-launch contract, not an assumption that
the command already accepts files.

| ID | Requirement | Completion gate |
| --- | --- | --- |
| R-35 | Manage files consistently through the server, including files outside sessions. | Establish machine-scoped filesystem authority without a viewer-local write bypass. |
| R-36 | Advertise supported operations, permissions, limits, and blockers. | Negotiate capabilities across server versions and revalidate authority and preconditions at mutation time. |
| R-37 | Preserve versions, conflict detection, durable outcome evidence, and retry safety. | Provide operation identity and status independent of a session, with fault tests for known success, known non-effect, and unknown outcomes. |
| R-38 | Make the explorer a file manager. | Cover creation, renaming, moving, copying, and permanent deletion, including dirty-buffer reconciliation and destructive-action confirmation. |
| R-39 | Give files identity and lifecycle independent of a session. | Open and retain a file without a session owner; share one mutable buffer across explicit splits while keeping each view's selection and scroll position independent. |
| R-40 | Restore mixed file and session surfaces and support files without a session. | Preserve file origin, focus, unsaved drafts, and pane layout across restart and when the window is too narrow for side-by-side panes; restore standalone files without creating a session. |
| R-41 | Open a file through `ev view <file>` with the explorer at the launch working directory. | Carry explicit file-launch intent and the captured working directory without creating a session or making a model request. |
| R-42 | Preserve directory and session-open command-line compatibility. | Keep `ev view DIR [--resume ID]` working; test `--`, spaces, files outside the working directory, remote paths, symlinks, and missing targets. |
| R-43 | Deliver the filesystem operation set in explicit phases. | Cover the operation matrix in the [Filesystem contract](filesystem.md), with unsupported capabilities reported rather than silently omitted or emulated. |
