# Workspace

The workspace is the main window of the viewer, ev's macOS desktop app.
Use it to find sessions, work on several side by side, and start new ones.
A session is one unit of agent work owned by
[the ev server](../getting-started.md#the-ev-server), independent of clients.
Read [Viewer overview](README.md) first, then [Architecture](architecture.md).

## Mental model

From left to right, the window holds the sidebar, main pane, and inspector.
The main pane normally shows the workbench: columns of tabs. The sidebar
finds sessions across machines, hosts running an ev server. The inspector
shows session files and details ([Inspector](panels.md#inspector)).

![Schematic of the viewer window with activity rows, mixed tabs, and an
inspector](../images/ev-view-workspace-window.svg)

A project is organizational: a name and an optional description, with no
repository or directory attached. Each server keeps its own catalog of
projects; read [Projects and placement](#projects-and-placement).

Pages such as settings, new-session drafts, setup pages, machine details,
and archive reviews cover the main pane without closing columns. At launch,
**Restoring workbench...** shows while the saved workbench loads from disk.
Menus, notifications, and the command palette ([Commands](commands.md))
overlay the window ([frame.rs](../../crates/ev-view/src/root/frame.rs)).

## Pane sizes

`Panes` in [layout.rs](../../crates/ev-view/src/layout.rs) shares widths and
visibility across sessions and saves them in `view-layout.json`.

| Pane | Default width | Bounds | Toggle |
| --- | --- | --- | --- |
| Sidebar | 272 points | 200 to 480 points | Cmd-B |
| Inspector | 280 points | 220 to 640 points | Cmd-R |

Drag either pane below 150 points to hide it; reopening restores the width
at the start of the drag. An inspector drag reserves 420 points for the feed,
the surface showing one session's events ([Feed](feed.md)), when room permits.
Its 220-point minimum still applies in narrow windows. Double-click either
pane's edge to restore its default width. The viewer saves sizes when a drag
ends and visibility on each toggle.

## The sidebar

The sidebar shows one activity list across machines, narrowed by filters.
Preparation rows (sessions being created) precede sessions and listing
errors. A listing is the session list fetched from each server; read
[Starting a new session](#starting-a-new-session) for preparation details.
The **Archive** footer opens the archived-session library
([sidebar.rs](../../crates/ev-view/src/root/sidebar.rs)).

Search, machine, and project filters combine: a row must satisfy all three.
Search matches every token across the title, machine, and project label.
While the query has text, an X button in the search field clears only the
query. Choose **All machines** or **All projects** to reset those filters.
The query scrolls horizontally to keep the caret visible. Projects from a
server's catalog, its list of projects, remain selectable without sessions
([session_filters.rs](../../crates/ev-view/src/root/session_filters.rs)).

**New** opens a draft with the selected project and machine, not a server
session. Unavailable combinations produce an error rather than rerouting.
A populated draft keeps its context instead of taking new filter values.

**More** offers **New in directory...**, **Manage projects...**,
**Settings...**, **Connect machine...**, **Archives...**, and machine details.
Selecting a catalog project adds **Archive selected project...**. It lists
that project's session trees across all known machines for confirmation,
then guides you through archiving each tree: a parent session and its
children. Only after success does it archive the project in each catalog
([project_archive.rs](../../crates/ev-view/src/root/project_archive.rs)).
A session's context menu changes its project association without moving files.

Child sessions start through `subagent` ([Subagents](../subagents.md)) and
nest under their parents, with indentation capped at three levels
([ancestry.rs](../../crates/ev-view/src/root/ancestry.rs)). Forks continue from
recorded messages without nesting under their origins; read [Forks](forks.md).

An expanded tree previews three descendant rows, then **View more (N)**;
**View less** restores the preview without changing the active session.
Opening a child reveals its tree. A folded tree, or rows past the preview, add
their most urgent [attention mark](#attention-marks) to the hiding row's status;
hidden running work never covers the row's own failed turn. Search and project filters show all
matching children without fold buttons; a machine filter keeps folds. Archived
parents and their descendants appear in **Archives...**; live forks stay listed.

A turn runs from the model's input to its final reply. An approval is a
person's yes or no on a pending tool call. A question asks you to answer or
choose before the model continues. The list ranks approvals and questions
first, running work second, unread results and failures third, then quiet
sessions. An active child promotes its tree
([activity.rs](../../crates/ev-view/src/root/activity.rs)).

Rows hold their order while hovered or keyboard-focused. Up and Down select
a row, Enter activates it, and Escape leaves the list.

The back and forward arrows, with tooltips **Back (Cmd-[)** and
**Forward (Cmd-])**, traverse up to 32 window visits, recording destinations
rather than column layouts. **Home** opens the retained new-session draft
([history.rs](../../crates/ev-view/src/root/history.rs)).

## Attention marks

A mark summarizes what a session needs from you. `mark` in
[attention.rs](../../crates/ev-view/src/attention.rs) selects the first
applicable row in this table; an archived session is always `Quiet`.

| Mark | Condition | Sidebar status |
| --- | --- | --- |
| `Approval` | An approval waits | **Approval** |
| `Question` | A question waits | **Question** |
| `Running` | A turn runs | **Working** |
| `Failed` | The last turn failed; a generated `blocked` label does not count | **Failed** |
| `Unread` | A turn finished after this viewer last showed the session | **New result** |
| `Quiet` | None of these conditions applies | No text |

Cmd-J opens the next approval, question, or unread result, or reports
**Nothing needs you**. Child-session results belong to their parent and
never count as unread.

`Seen` records what this viewer showed in `view-seen.json`, so unread marks
survive a restart. On first use, earlier completed turns count as read. A
missing or unreadable seen record starts a new baseline. Sidebar rows use
status text, not dots, and request no animation frames. An unreachable
machine replaces session status with **Offline**
([rows.rs](../../crates/ev-view/src/root/rows.rs)).

## Tabs, columns, and the workbench

Open sessions belong to the window, independent of sidebar grouping. Closing
a tab detaches the viewer, not the session. **Reopen Closed Tab** remembers
up to 12 session tabs ([tabs.rs](../../crates/ev-view/src/root/tabs.rs)).

Above 12 session tabs, `trim_tabs` closes the least recently used eligible
tab. It skips the tab being opened, selected or visible sessions, sessions
in a context dock (a bounded preview of another session without its own
tab), and local work such as drafts, pending sends, or pending forks. If all
tabs are protected, more than 12 stay open: 12 is a target, not a ceiling.

Each column has an active tab and a width. A tab holds a session, a file
opened through a session, or a [Terminal](terminal.md). Terminals open in the
focused column. Each tab belongs to one column
([workbench.rs](../../crates/ev-view/src/root/workbench.rs)).

Columns default to 560 points and clamp to 400 to 1600 points. Menu labels
call a column a pane.

| Action and default key | Effect |
| --- | --- |
| **Move Session Beside**, Cmd-Option-Right; **Move Tab Beside**, Cmd-Option-Up | Move the focused tab to the next column, creating one if needed. |
| **Move Tab to Next Column**, Cmd-Ctrl-Option-Right; **Move Tab to Previous Column**, Cmd-Ctrl-Option-Left | Move the focused tab, wrapping. With one column, either direction creates a column to the right. |
| **Move Tab Left**, Cmd-Option-Shift-Left; **Move Tab Right**, Cmd-Option-Shift-Right | Reorder within the column. |
| **Merge Pane (Keep Tabs)**, Cmd-Option-W | Move the column's tabs into its neighbor. |
| **Merge Pane**, Cmd-Option-Down | Same as **Merge Pane (Keep Tabs)**, then scroll the focused column into view. No tab closes. |
| **Swap Panes**, Cmd-Option-S | Swap the focused column with the next one. |
| **Widen Pane**, Cmd-Option-Equals; **Narrow Pane**, Cmd-Option-Minus | Change width by 40 points. |
| **Focus Next Pane**, Cmd-Option-]; **Focus Previous Pane**, Cmd-Option-[ | Focus the active tab of the neighboring column. |

Drop a tab on a column's bar, tab strip, or middle third to move it there.
Drop on an outer third to split on that side, using half the width with a
400-point minimum. A fork opens to the right without taking focus.

With one session tab in one column, the session fills the main pane without
a tab strip. Multiple columns scroll horizontally, each with its own strip;
the inspector appears once at the right for the focused session
([workbench_ui.rs](../../crates/ev-view/src/root/workbench_ui.rs)).

The workbench store saves layout and drafts to disk, restoring session tabs,
saved session-local state, and eligible composer drafts (message-input text).
File tabs are transient; terminal tabs retain their IDs for reattachment.
Only one viewer can write the saved workbench. Drafts saved while another viewer holds its lock need **File** >
**Recovery Drafts**, as do oversized drafts
([persistence.rs](../../crates/ev-view/src/root/persistence.rs)).
Read [Local storage](architecture.md#what-the-viewer-stores-locally).

## Crumbs

The session bar is the strip of controls atop a session. Its crumbs, or
breadcrumb links, show the project, parent sessions from outermost to nearest,
and title ([crumbs.rs](../../crates/ev-view/src/crumbs.rs)). The path follows
`parent` links across machines, not fork origins. An unlisted parent ends as
a short-ID crumb; a cycle also ends it. The outermost listed parent supplies
the project ([listing.rs](../../crates/ev-view/src/root/listing.rs)).

Click a project crumb to reveal it in the sidebar or a parent to open it.
With multiple parents, all but the nearest fold into a **...** crumb;
click it to expand. When the bar is too narrow, all parents fold.

## Projects and placement

Edit a server's project catalog through **More** > **Manage projects...**
([work_project_manager.rs](../../crates/ev-view/src/work_project_manager.rs)).
Per-session Git checkouts come from Git inputs, named sources copied into
the session's working directory; read [Inputs](../sessions.md#inputs).

Placement is the machine suggested for a project's next session. The viewer
ranks reachable machines with an unarchived project catalog entry by memory
(under 1 GiB available is a last resort), then 1-minute load average per
processor in steps of 0.25 (missing load last), then the machine named for
the project in `view-placement.json`, then name
([placement.rs](../../crates/ev-view/src/placement.rs)). The viewer reads
`view-placement.json` if present and never writes it. Ranking uses the last
listing, so projects with no reachable machine get no suggestion.

The empty main pane's **New session** button uses this ranking. It checks
projects of live sessions without parents by most recent update, then
catalog projects by ID, and offers the first with a suggested machine
([empty.rs](../../crates/ev-view/src/root/empty.rs)).

A new draft without filters selects the local machine if reachable, or the
first reachable machine otherwise. Sidebar-filter starts select the filtered
machine, or the first reachable one whose catalog has the project
([root/new_session.rs](../../crates/ev-view/src/root/new_session.rs)).

## Starting a new session

**New Session** (Cmd-N), **Home**, and **New** open a retained draft without
creating server state. It accepts a project, a Git copy (repository, branch,
and optional full commit), files from an archived session's volume (a
server-owned directory), or a local folder copy
([src/new_session.rs](../../crates/ev-view/src/new_session.rs)). Folder copies
require a connection to the server on this machine through its local socket;
read [Reach the server](../http-api.md#reach-the-server).
[Composer](composer.md) covers message-input controls.

A setup tracks creation in a sidebar preparation row and a main-pane setup page.

Sending a new-session draft starts a setup that uploads attached screenshots
and sends its frozen first message, opening the session if its page is visible.
A non-draft start comes from another creation form, such as the
[directory form](#directory-sessions). There you can queue a first message
while creation runs and keep writing an unsent draft.
If the page is visible when creation finishes, the session opens, sends the
queued message automatically, and keeps the draft in its message input. If
hidden, the setup sends the queued message itself. An unsent draft keeps
the row **Ready** until you open it
([starting.rs](../../crates/ev-view/src/root/starting.rs),
[starting_origin.rs](../../crates/ev-view/src/root/starting_origin.rs)).

```mermaid
stateDiagram-v2
  state "Setting up" as SettingUp
  [*] --> SettingUp: Create request
  SettingUp --> Sending: Upload screenshots or send a waiting message
  SettingUp --> [*]: Non-draft start opens directly or leaves no pending work
  SettingUp --> Ready: Non-draft start waits for you
  SettingUp --> Failed: Creation fails
  SettingUp --> Stopped: Canceled
  Sending --> Failed: Upload, submit, or activation fails
  Sending --> [*]: Sent, open if visible or remove empty row
  Sending --> Ready: Sent while hidden, next draft waits
  Failed --> SettingUp: Retry creation
  Failed --> Sending: Retry uploads or send
  Failed --> [*]: Discard
  Stopped --> SettingUp: Retry
  Stopped --> [*]: Discard
  Ready --> [*]: Open session
```

Retries reuse the creation ID and first message, resume remaining screenshot
uploads, and keep completed uploads. Directory corrections after failure use
a new ID, from the directory form or an [`@dir:` draft](#directory-sessions),
so late results cannot select the wrong directory. Canceling can leave a
session on the server. **Discard** never deletes server work. It forgets a
setup without a session; for a draft whose session exists, it drops the
frozen first message and keeps your next draft in that session. It opens the
session only if the setup page is visible.

## Directory sessions

A directory session uses an existing directory on the server's machine,
without copying, cloning, or a managed volume. From a new-session draft:

1. Type `@` in the composer; choose **Use existing directory...** in the picker.
2. Enter an absolute path, `~`, or `~/...` in **Directory**. Spaces are allowed.
3. Press Enter or click **Use directory**. Escape closes the field and keeps
   the path for reopening on the same server. For a path without spaces, you
   can instead accept a suggestion such as `@dir:~/work/repo` in the composer.

Relative paths and `~user` are invalid; the server expands its own home
directory. Paths preserve case, spaces, and Unicode. Accept the mention to
select the directory and pin the draft to that server; raw text does not
select it. You can assign one project to the session.

Copied inputs and managed outputs (a server-owned volume for the session's
files) are unavailable; attachments and file creation still work. Accepted
`@dir:` mentions remain as text in the first message, so a directory-only
message still supplies the first input.

**New Directory Session** (Cmd-Shift-N), or **More** > **New in directory...**,
opens a separate form for selecting a machine and an existing directory
([directory_session.rs](../../crates/ev-view/src/directory_session.rs)). Read
[Launch the viewer](README.md#launch-the-viewer) for terminal launch forms.

## Pitfalls and invariants

- Key UI state by `(machine, session id)`, not row index: refreshes reorder.
- Closing or evicting a session tab never archives its server session.
