# Panels

Most of your time in the ev viewer goes to a session's feed and its
message box. This page describes the other surfaces: pages that replace
the session area (a machine, projects, archives, memory), the Settings
window content, the session's Changes tab, and panes that open beside a
session (the inspector, the timeline).

Several pages open from the sidebar's **More** menu. Its entries include
**Manage projects…**, **Settings…**, **Connect machine…**, **Archives…**,
and one **Machine: NAME** entry for each connected machine. Key bindings
named here are defaults; [Commands](commands.md) lists and rebinds them.

**Two actions on this page remove data. Archiving a session starts at
once, with no confirmation, and removes the session's managed workspace.
Deleting an archived session removes its history for good. Read
[Archive a session](#archive-a-session) and
[Delete archived sessions](#delete-archived-sessions) first.**

| Surface | Open it with |
| --- | --- |
| Machine page | **More** > **Machine: NAME**, or a machine result in the palette |
| Connect a machine | **More** > **Connect machine…** |
| Projects | **More** > **Manage projects…** |
| Memory | Inspector, machine page, or a memory notification |
| Settings | `cmd-,`, or **More** > **Settings…** |
| Notifications | The bell |
| Archives | **More** > **Archives…**, or the sidebar's **Archive** row |
| Archive review | Opens when an archive needs a decision, or **Review this archive** in Archives |
| Changes | The bar's `+N,-N` button, `cmd-shift-c`, or `/changes` |
| Inspector | `cmd-r` |
| Timeline | `/timeline` |

A "machine" here is one ev server that the viewer is connected to: the
local one, or a remote one. See [Remote work](../remote.md).

## Machine page

The machine page answers "what is this server doing right now".

- **Host rows.** Load, memory, disk, and session counts, with small
  charts that reach back 2 minutes. The page also shows the server build.
- **Configured providers.** The provider connections the server has and
  their models. The page states its limit: `Configuration only ·
  credentials and connectivity are not verified`.
- **Activity.** One lane per session for the last hour, with its turns,
  tool calls, and approvals, and how busy the hour was.
- **Projects.** Each directory that sessions work in, with its branch, its
  uncommitted changes, and its session count.
- **Running commands.** Shell commands that are still running, grouped by
  the session that owns them. **Open session** jumps to the owner.
- **Memory.** The facts stored for this machine (see Memory below).
- **Sessions.** The machine's sessions, most recently updated first, 25
  per page with **Previous** and **Next**.

**Refresh** asks the server again. When a poll fails, the last report
stays on screen with the error.

## Connect a machine

This dialog adds a remote ev server that you reach over SSH. Enter an SSH
alias or `user@host`, or choose **Find SSH hosts** to pick from your local
SSH configuration. Listing hosts contacts nothing: `No hosts are contacted
until you connect`.

**Connect** checks whether ev runs on the host and does not change the
remote machine. If ev is missing or stopped, the dialog offers a separate
step that you confirm:

- **Install and start** copies the worker that ships with the viewer to
  `~/.local/share/ev/ssh/bin/` on the host and starts it. The dialog
  states its bounds: `No sudo, downloads or credentials copied. Existing
  installations stay unchanged.`
- **Start Ev** starts the server that is already installed: `No
  installation or upgrade.`

**Advanced** exposes the connection name, an SSH config path, and the
remote socket path. A connection that succeeds is saved as an SSH worker
in the viewer's settings file (see Settings below), where **SSH workers**
lists it and **Remove worker** removes it.

## Projects

A project is a name and an optional description that groups sessions in
the sidebar. It is independent of repositories: the page says `Organize
sessions. Repositories and folders are optional working-copy inputs,
selected when writing a prompt.`

The catalog of projects is stored by each machine's server; with several
machines, pick the machine first. On the page you create a project (**New
project**), rename or describe it (**Save**), and bring an archived one
back (**Restore project**). **Delete**, then **Confirm delete**, removes
the project's catalog entry. It does not archive or delete the sessions
that were in the project, and it touches no files.

To move a conversation, open a session's menu and choose **Move to
project...**. Only the conversation moves: `Working directories and files
never move.` Only a top-level session can move, and only to a project
that is not archived, on the machine that runs the session.

**More** > **Archive selected project…** appears while the sidebar is
filtered to one project. It lists the project's conversations on every
connected machine (`Nothing has been archived` at that point), and after
**Confirm frozen scope** it takes you through one archive review per
conversation, then marks the project archived. Sessions that join the
project after the list was captured are not included.

## Memory

Memory is the set of short facts ev keeps so that later sessions start
with them. [Memory](../memory.md) explains the model. The viewer shows one
panel in three places, each with its own scope:

| Scope | Where | Contains |
| --- | --- | --- |
| Session | The inspector's **Memory** section | Facts the session recalled, added, updated, or forgot |
| Machine | The machine page | Facts of that server's machine |
| Project | A project's memory page | `Facts every session in <project> starts with, on every machine.` |

In the panel you can:

- add a fact with **Remember something** (one or two sentences);
- edit a fact in place;
- forget a fact with the X on its row. A `Forgot` line then offers
  **Undo** for 10 seconds. Forgetting marks the fact; it is not erased;
- move a fact with the arrow on its row, then **Move to** and a scope;
- **Accept** or **Reject** a suggestion from consolidation, the
  background routine that tidies memory. A suggestion reads `Suggested:
  Move to <scope>` or `Suggested: Forget`;
- in a session's panel, **Restore** a fact that was forgotten since the
  session used it, or **Undo** a merge that consolidation applied.

A panel draws 40 facts and then offers **Show N more**.

## Settings

Settings has four tabs.

| Tab | Holds | Stored |
| --- | --- | --- |
| General | Notification sounds, [Dictation](dictation.md), SSH workers | `~/.ev/settings.json` on your Mac (`EV_HOME` moves it) |
| Providers | Model provider connections and their login | On the selected machine |
| Defaults | Which connection, model, and effort each role uses | On the selected machine |
| Shortcuts | Key bindings | See [Commands](commands.md) |

General settings belong to this viewer. Providers and Defaults belong to a
machine and apply to new work: `Saved. Applies to new work; running tasks
keep their selection.` For a remote machine, connections and login are
read-only; Defaults stay editable. [Providers](../providers.md) describes
every field.

Each tab saves by itself with **Save**. If the settings file changed on
disk since the window loaded it, the save stops with `Settings changed on
disk. Reload before saving`.

**Reload discards your unsaved edits in that tab; the button asks for a
second click to confirm.** Closing Settings with unsaved edits asks
**Keep editing** or **Discard and close**. On the Providers tab, **Log
out** changes the machine's stored login at once, and **Remove
connection** takes effect when you save.

## Notifications

Servers raise a notification when a session needs you. The viewer adds
its own entries for the outcome of an operation, such as a deletion. A
notification appears as a toast and stays in the notification center
behind the bell, grouped under **Today** and **Earlier**. Click one to
open its session. The buttons depend on the kind:

| Notification | Buttons |
| --- | --- |
| `Approval needed` | **Approve**, **Deny** |
| `Question` | The question's options |
| `Goal paused` | **Resume**, **Clear** |
| `Turn failed` | **Retry**, which sends a message that asks the model to check what the turn left done and try again |
| `Jev: not done`, `Jev: uncertain` (the goal judge; see [Plan mode](planning.md)) | **Continue**, **Dismiss** |
| `Finished` | None |

A button acts on the session at once. When another client controls the
session, the first click only arms the button (`Another client has
control; click again to take it`), and the second click takes control and
acts. Esc closes the center and returns the keyboard to where it was.
**Mark all read** clears the unread state on the viewer and on the
servers; an empty center reads `All caught up`.

## Archive a session

Archiving closes a session and keeps its record. Start it with `/archive`,
with **Archive** in a session's menu, with the archive icon that appears
when you hover a session in the sidebar, or by dragging a session onto
the sidebar's **Archive** row.

**Archiving starts at once. There is no confirmation and no undo. It
stops active work in the session and in its subagent sessions that are
not archived yet, closes them, and removes each one's managed workspace
(the Git checkout that ev prepared for it). The history stays.**

```mermaid
flowchart TD
    A["/archive or an Archive control"] --> B["Stop work and close: subagents first, then the session"]
    B --> C{"Managed workspace clean?"}
    C -->|"yes, or none"| D["Workspace removed, tab closes"]
    C -->|"uncommitted files or unpushed commits"| E["Workspace kept, archive review opens"]
    E -->|"Discard changes…, Discard permanently"| D
    E -->|"Back to chat"| F["Session stays closed, workspace stays, cleanup pending"]
```

The session's auto-generated summary, when it has one, is stored as the
archive's summary.

Sessions that you start now have no managed workspace: no current
command or viewer action creates one, and only sessions from an earlier
journal carry one; see [Sessions](../sessions.md). A session without a
managed workspace loses no files when you archive it. A directory you
chose, a volume, and the folder of a session started without a project
are all left alone.

When the archive cannot finish, the archive review opens with the reason
(see [Archive review](#archive-review)). Common cases:

| Notice | What to do |
| --- | --- |
| `Workspace kept: uncommitted files or unpushed commits prevent cleanup.` | The session is already closed. **Inspect workspace** opens its files. To keep the work, commit and push it, then choose **Retry archive cleanup** in the session's menu or **Finish archive cleanup** in Archives. To drop it, discard as described below. |
| `Another client has control. Click the archive button again to take control and archive.` | Click the archive button again. |

**Discard changes… deletes work. It asks `Discard uncommitted files and
unpushed commits permanently for MACHINE / SESSION? This cannot be
undone.` Keep changes goes back. Discard permanently removes that one
workspace with everything in it that was not pushed; it responds to a
mouse click only, not to the keyboard. Each other workspace asks again.**

## Archives

The Archives page is the library of archived sessions: `A place for work
worth revisiting`. Type in **Search records** to filter by title,
summary, label, machine, or repository. A row reads `Reviewed`, `Not
reviewed`, or `Cleanup pending`, with its last updated date below the title.
Select a record to read its summary and choose:

| Control | Shows or does |
| --- | --- |
| **Approved summary** | The stored summary and labels, shown by default |
| **Full record** | The session's full conversation, read-only |
| **Execution timeline** | The session's timeline |
| **Start from context** | Opens the new-session page with a context block that cites the archived summary as reference material. Shown for a reviewed record. |
| **Review this archive** | Opens the archive review for a record that has no summary yet |
| **Finish archive cleanup** | Retries a workspace cleanup that did not complete |

**Record details** expands the source identifier, repository, and retention
information. Cleanup and offline notices stay visible. The full record and
timeline load only when opened. **Back to app** returns to your workspace;
the session sidebar's saved layout is preserved.

Use Up/Down to browse from the search field or list, Enter to open the full
record, and Tab to reach actions. With the list focused, Cmd-A selects the
visible results. Escape clears checked records before leaving Archives.

A record does not depend on its workspace: `Workspace removed · Full
session record retained`. A record of an offline machine stays listed,
but its full record needs a connection.

### Delete archived sessions

**Deleting removes a session's history and attachments from its server
for good. Nothing keeps a copy, and the library entry goes with it.**

Only an archived session can be deleted. There are three ways to ask:

- In Archives, check records (click a row's box, or `cmd`-click a row;
  `shift`-click checks a range; **Select all** checks every record the
  search shows), then click **Delete**.
- In the sidebar, hover an archived session and click the trash icon.
- In an archived session's menu, choose **Delete...**.

Each opens a dialog, `Delete this archived session?` or `Delete N
sessions?`, that says what goes: `Its history and attachments are removed
for good.`, `Includes N subagents.` when subagent sessions go with it,
and `Workspace files are not removed.` Deleting a session also deletes the
archived subagent sessions under it. **Delete permanently** deletes;
**Cancel**, Esc, or a click outside the dialog leaves everything as it
was. If a session in the selection has an unsaved file draft, the dialog
adds `Unsaved file drafts in these sessions will also be discarded.`

The viewer refuses a deletion it cannot do safely and says why:

| Message | Cause |
| --- | --- |
| `Archive the parent session before deleting its subagent` | The session's parent is not archived. |
| `Active subagent history cannot be deleted; archive it separately first` | A subagent session under it is not archived. |
| `Refresh all machines before deleting; a peer is offline` | A connected machine is offline and could hide a subagent session. |
| `Its journal is damaged; repair or remove the file on the server` | The server could not read the session's record. |

## Archive review

The archive review is a page with the summary and labels that an archive
stores, and with the state of its workspace cleanup. It opens in three
cases: an archive could not finish (above), you chose **Review this
archive** or **Finish archive cleanup** in Archives, or you are archiving
a project.

While the record has no stored summary, you can write the summary (at
most 16 KiB) and add up to 12 labels of at most 40 characters each.
**Refresh draft** asks the server for a new suggestion; if you already
edited the summary, your text is kept. **Archive session** stores the
summary and labels and runs the same archive as above, with the same
effect on work and workspaces: `History stays. Archiving stops active
work and removes any managed workspaces in scope after cleanup checks.`
The page also counts the subagent sessions in scope.

**Details** lists each workspace as `Removed:` or `Changes remain:`,
with the error text. **Full record** and **Timeline** open the session.
**Back to chat** leaves the page. It does not undo anything that already
happened: a session that was closed stays closed, and a workspace that
was removed stays removed.

## Changes

Changes lists every file that the session and its subagents changed,
grouped by machine and directory, with how much each changed and who
changed it. It opens as a tab of its own in the focused column, so the
conversation stays where it was; drag the tab to the side of a column to
see both at once ([Workspace](workspace.md#columns)). The bar's
`+N,-N` button, `cmd-shift-c`, and `/changes` open the tab, or focus it
when it is open. Select a file and choose a view:

| View | Shows |
| --- | --- |
| **Net** | The file's net diff, computed by the server of the session that changed it |
| **Steps** | Each edit in order; **Show in transcript** jumps to the tool call |

**Edit** opens the file in the editor; see [Documents](documents.md). A
diff preview shows its first 10 lines, then **Show N more lines**. With
the tab focused, `j` and `k` or the arrow keys pick a file, Enter
switches between **Net** and **Steps**, and Esc goes back to the
conversation's tab; the Changes tab stays open. **Show in transcript**
also leaves the Changes tab open. Close it as any tab, with Cmd-W or its
close button. It keeps the file you picked while it is open; the file
list's width lasts while the session is open.

You can review from here. **Add comment** or **Suggest edit** on a diff
line or range writes the comment in that session's message box, and the
line shows `Commenting in composer`. The conversation comes into view and
takes the keys; when it shared a column with the Changes tab, it moves to
a column of its own on the left, so the diff and the box both show. Comments also attach to parts of an
answer, prompts, tool calls, and plan steps. Drafts stay local until you
send them, and they go to the session together as one message.

## Inspector

The inspector is the right-hand pane with the details of the selected
session. Its sections are **Summary**, **Goal**, **Plan**,
**Instructions**, **Memory**, **Activity**, **Tools**, **Files**,
**Skills**, and **Linked sessions**. **Set a goal** starts a goal from
here. An explicit goal shows its state, turn budget, full Markdown
objective, and Pause or Resume, Edit, and Clear controls. Verified goals
offer Clear. The Plan section links to the available draft in the editor
and also retains any recorded progress steps. A field you edited by hand is marked **Edited** and offers **Reset
to auto**. **Inspect loaded context and prompt** opens the context the
session loaded.

The working directory below the machine row copies its full absolute path
when clicked. Hover to see the copy action, full path, and machine. Pod
sessions show and copy the pod workspace. An unavailable directory stays
visible as a dimmed row with an explanation and cannot be copied.

## Timeline

The timeline shows where a session's time went. It has two views:
**Chart** (operations over time, with a **Processes** lane for the shell
commands that ran) and **Graph** (`Aggregate call time; parallel work
adds`). In the chart, drag to focus a time slice and double-click a span
to zoom; **Back** and **Reset** undo the zoom. Selecting an operation
offers **Zoom** and **Show in transcript**. **Subagent details: on** or
**off** includes or hides the operations of subagent sessions.

## For contributors

All paths are under `crates/ev-view/src/`.

- [machine.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/machine.rs),
  [projects.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/projects.rs),
  [processes.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/processes.rs),
  [activity.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/activity.rs): the machine page
  and its sections.
- [connect_machine.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/connect_machine.rs): SSH
  discovery, verification, and setup.
- [work_project_manager.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/work_project_manager.rs)
  and [root/project.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/project.rs): the
  project catalog and moving a conversation.
- [memory.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/memory.rs): the memory panel for
  all three scopes.
- [settings.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/settings.rs) with
  [store.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/settings/store.rs),
  [providers.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/settings/providers.rs), and
  [workers.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/settings/workers.rs).
- [notify.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/notify.rs): the inbox, toasts, and
  notification center.
- [archives.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/archives.rs) and
  [archive_review.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/archive_review.rs): the
  library and the review page.
  [root/archive_review.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/archive_review.rs)
  sends the archive requests, children first;
  [root/delete.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/delete.rs) plans,
  confirms, and sends deletions; and
  [root/project_archive.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/project_archive.rs)
  archives a project.
- [changes.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/changes.rs),
  [session/changing.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/changing.rs),
  [diff.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/diff.rs),
  [review.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/review.rs), and
  [comments.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/comments.rs): the changeset,
  diffs, and review comments.
- [inspector.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/inspector.rs) and
  [timeline.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/timeline.rs).
- [root/session_filters.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/session_filters.rs):
  the sidebar menu that opens most of these pages, and
  [root/open.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/open.rs): the `Page` enum
  that hosts them.
