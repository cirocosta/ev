# Panels

Most of your time in the ev viewer goes to a session's feed and its
message box. This page describes the other surfaces: pages that replace
the session area (a machine, projects, archives, memory), the Settings
window content, and panes that open beside a session (Changes, the
inspector, the timeline).

Several pages open from the sidebar's **More** menu. Its entries include
**Manage projects…**, **Settings…**, **Connect machine…**, **Archives…**,
and one **Machine: NAME** entry for each connected machine. Key bindings
named here are defaults; [Commands](commands.md) lists and rebinds them.

| Surface | Open it with |
| --- | --- |
| Machine page | **More** > **Machine: NAME**, or a machine result in the palette |
| Connect a machine | **More** > **Connect machine…** |
| Projects | **More** > **Manage projects…** |
| Memory | Inspector, machine page, or a memory notification |
| Settings | `cmd-,`, or **More** > **Settings…** |
| Notifications | The bell |
| Archives | **More** > **Archives…** |
| Archive review | `/archive`, or **Archive** in a session's menu |
| Changes | `cmd-shift-c`, or `/changes` |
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
remote machine. If ev is missing or stopped, the dialog offers **Install
and start** or **Start Ev** as a separate step that you confirm.
**Advanced** exposes the connection name, an SSH config path, and the
remote socket path.

## Projects

A project is a name and an optional description that groups sessions in
the sidebar. It is independent of repositories: the page says `Organize
sessions. Repositories and folders are optional working-copy inputs,
selected when writing a prompt.`

On the page you create a project (**New project**), rename or describe it
(**Save**), delete it (**Delete**, then **Confirm delete**), and bring an
archived one back (**Restore project**). To move a conversation, open a
session's menu and choose **Move to project...**. Only the conversation
moves: `Working directories and files never move.`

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
- **Forget** a fact, and take it back with **Undo** within 10 seconds;
- **Move to** another scope;
- **Accept** or **Reject** a suggested fact;
- **Restore** a forgotten fact, or **Undo** a merge that consolidation
  applied.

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
second click to confirm.**

## Notifications

Servers raise a notification when a session needs you: an approval, a
question, a finished or failed turn. A notification appears as a toast and
stays in the notification center behind the bell, grouped under **Today**
and **Earlier**. From a toast or the center you can **Approve** or
**Deny** a tool call, answer a question, open the session, or **Dismiss**.
**Mark all read** clears the unread state; an empty center reads `All
caught up`.

## Archives

Archiving closes a session and keeps its record. The Archives page is the
library of those records: `A place for work worth revisiting`. Search the
records, select one, and choose:

| Control | Shows or does |
| --- | --- |
| **Summary** | The approved summary and labels |
| **Full record** | The session's full record |
| **Execution timeline** | The session's timeline |
| **Start from context** | Starts a new session whose prompt cites the archived summary as reference material |
| **Review this archive** | Opens the archive review for a record that was never reviewed |
| **Finish archive cleanup** | Retries a workspace cleanup that did not complete |

**Delete in the library permanently removes the session's history, not
only the library entry.**

A record does not depend on its workspace: `Workspace removed · Full
session record retained`.

## Archive review

The review is the step between asking to archive a session and the
archive itself. It shows a suggested summary and labels that you can
rewrite (**Refresh draft** asks for a new suggestion and keeps your
edits), and it lists what the archive covers, including subagent
sessions.

**Archiving stops active work in the session and its listed descendants,
and removes their managed workspaces after cleanup checks. The history
stays.**

A workspace with uncommitted files or unpushed commits is kept, and the
review says so. **Discard changes…** followed by **Discard permanently**
deletes that work for one workspace; it cannot be undone. **Cancel** or
**Back to chat** leaves the session as it was.

## Changes

The Changes pane lists every file that the session and its subagents
changed, grouped by machine and directory, with how much each changed and
who changed it. Select a file and choose a view:

| View | Shows |
| --- | --- |
| **Net** | The file's net diff, computed by the server of the session that changed it |
| **Steps** | Each edit in order; **Show in transcript** jumps to the tool call |

**Edit** opens the file in the editor; see [Documents](documents.md). A
diff preview shows its first 10 lines, then **Show N more lines**.

You can review from here. **Add comment** or **Suggest edit** on a diff
line or range creates a draft comment; comments also attach to parts of an
answer, prompts, tool calls, and plan steps. Drafts stay local until you
send them, and they go to the session together as one message.

## Inspector

The inspector is the right-hand pane with the details of the selected
session. Its sections are **Summary**, **Goal**, **Plan**,
**Instructions**, **Memory**, **Activity**, **Tools**, **Files**,
**Skills**, and **Linked sessions**. **Set a goal** starts a goal from
here. A field you edited by hand is marked **Edited** and offers **Reset
to auto**. **Inspect loaded context and prompt** opens the context the
session loaded.

## Timeline

The timeline shows where a session's time went. It has three views:
**Chart** (operations over time), **Graph** (aggregate call time, where
`parallel work adds`), and **Processes**. In the chart, drag to focus a
time slice and double-click a span to zoom; **Back** and **Reset** undo
the zoom. Selecting an operation offers **Show in transcript**.

## For contributors

All paths are under `crates/ev-view/src/`.

- [machine.rs](../../crates/ev-view/src/machine.rs),
  [projects.rs](../../crates/ev-view/src/projects.rs),
  [processes.rs](../../crates/ev-view/src/processes.rs),
  [activity.rs](../../crates/ev-view/src/activity.rs): the machine page
  and its sections.
- [connect_machine.rs](../../crates/ev-view/src/connect_machine.rs): SSH
  discovery, verification, and setup.
- [work_project_manager.rs](../../crates/ev-view/src/work_project_manager.rs)
  and [root/project.rs](../../crates/ev-view/src/root/project.rs): the
  project catalog and moving a conversation.
- [memory.rs](../../crates/ev-view/src/memory.rs): the memory panel for
  all three scopes.
- [settings.rs](../../crates/ev-view/src/settings.rs) with
  [store.rs](../../crates/ev-view/src/settings/store.rs),
  [providers.rs](../../crates/ev-view/src/settings/providers.rs), and
  [workers.rs](../../crates/ev-view/src/settings/workers.rs).
- [notify.rs](../../crates/ev-view/src/notify.rs): the inbox, toasts, and
  notification center.
- [archives.rs](../../crates/ev-view/src/archives.rs) and
  [archive_review.rs](../../crates/ev-view/src/archive_review.rs).
- [changes.rs](../../crates/ev-view/src/changes.rs),
  [session/changing.rs](../../crates/ev-view/src/session/changing.rs),
  [diff.rs](../../crates/ev-view/src/diff.rs),
  [review.rs](../../crates/ev-view/src/review.rs), and
  [comments.rs](../../crates/ev-view/src/comments.rs): the changeset,
  diffs, and review comments.
- [inspector.rs](../../crates/ev-view/src/inspector.rs) and
  [timeline.rs](../../crates/ev-view/src/timeline.rs).
- [root/session_filters.rs](../../crates/ev-view/src/root/session_filters.rs):
  the sidebar menu that opens most of these pages, and
  [root/open.rs](../../crates/ev-view/src/root/open.rs): the `Page` enum
  that hosts them.
