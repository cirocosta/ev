# Workspace

The workspace is the viewer's main window: a sidebar that lists sessions,
and a middle area of columns and tabs that shows them. Read this page to
find a session, open several side by side, start a new one, and learn what
the viewer remembers between launches.

The smallest example: run `ev view`, click a session in the sidebar to
open it in a tab, and press Cmd-N to start a new one. A session is one
unit of agent work that lives on an ev server. Tabs only show sessions:
closing a tab, or quitting the viewer, does not stop or archive one.

The sidebar sits beside a workbench of panes. Each pane has a tab strip
and shows one tab at a time. Panes can sit side by side or stack vertically.
Files, Details, and Prompt open as views rather than a separate inspector.

This page names keys by their defaults. [Commands](commands.md) has the
complete table and explains how to change them.

## Sidebar

The sidebar is one feed of the sessions of every machine the viewer can
reach. Its header has a **New** button, a search box, a machine filter, a
project filter, and a **More** menu. Cmd-B shows or hides the sidebar.

### Order and marks

Rows sort by what they need from you, then by recency:

1. Sessions where an approval or a question waits.
2. Sessions with a running turn.
3. Idle and closed sessions, including those with an unread result or a
   failed last turn.

Within a group, the most recent session comes first. While the pointer is
over the sidebar, or the sidebar has keyboard focus, the order holds still
so rows do not move under you.

Each row shows its title and age, then its project and machine. A
colored status word at the right of the second line is the row's mark:

| Status word | Meaning |
| --- | --- |
| `Approval` | An approval waits. |
| `Question` | A question waits. |
| `Working` | A turn is running. |
| `New result` | A turn finished since you last looked. The title is also heavier. |
| `Failed` | The last turn failed. |
| `Offline` | The viewer cannot list the session's machine; the row is dimmed. |
| None | Idle and seen, or closed. |

A parent row also shows the most pressing mark of the rows it hides.

### Subagents and archived sessions

A subagent is a child session that another session started. Subagents
nest under the session that delegated them. A branch shows its first three
rows; a **View more (N)** row expands the rest. A fork is an independent
conversation and gets a row of its own. See [Subagents](../subagents.md)
and [Forks](forks.md).

Subagents file under their outermost listed parent's project, including
parents on another machine. They follow a parent's move to another project
in rows, filters, search, the command palette, and machine pages. If a
parent is unavailable, the outermost listed session's own association applies.

Closed sessions are archived and leave the sidebar. Open **More >
Archives...** to browse them. **More** also has **Settings...**.

### Filters and search

Use the machine and project menus to narrow the session list. Choose
**Unassigned** in the project menu to see sessions filed under no project.
These menus keep your folds and the usual three-child preview with
**View more (N)**. Click the chevron on a parent row to collapse or expand
its branch, even while a menu filter is active.

The search box keeps sessions where every word you type appears in the
title, the machine name, or the project name. A nonblank search temporarily
opens matching branches and hides their fold controls. Clear the search to
restore your previous folds.

Opening a session that the filters hide clears only the filters that hide
it. The viewer does not save the search text or the filters: each launch
starts with all machines and all projects.

When nothing shows, the sidebar says why: `Looking for ev servers`,
`No sessions yet`, or `No matching sessions`. A machine that cannot be
listed adds a row with its name and the error, and its entry in the
machine menu ends in `offline`.

### Rows, cards, and the context menu

Click a row to open the session. With the sidebar focused, Up and Down
move through rows, Enter opens the row, and Esc returns focus to the
window.

Right-click a session row or tab for its context menu:

| Item | Availability |
| --- | --- |
| Open | Opens the session. |
| Open Beside, Move Tab Beside | Opens or moves the tab beside the current pane when a destination is available. |
| Rename | Opens the title editor when the session can be opened. |
| Copy Session ID, Copy Session Directory | Copy the ID or working directory; the directory is disabled if unavailable. |
| Mark as Read, Mark as Unread | Available for a non-subagent with an unread or finished turn. |
| Archive, Retry archive cleanup | Available according to the session's archive state. |

The copied directory is on the session's machine, which can differ from
the viewer's. Use the conversation to answer approvals and questions or
stop a turn. See [Panels](panels.md) for archive actions.

## Projects

A project is a name and a description that groups sessions. It does not
imply a repository or a directory. A root session belongs to a project
through an explicit association. Its subagents inherit that grouping;
sessions without an effective association appear under
**Unassigned** in the project filter.

The project filter and search use the server's project catalog. Manage
projects in the server or CLI; **Manage projects...** in the More menu is
not active in this viewer.

## Machines

The viewer talks to the local ev server and to every machine that server
knows about. It lists sessions every 5 seconds and looks for machines
every 60 seconds. **Connect machine...** in the More menu is not active;
see [Remote work](../remote.md) to connect machines.

## Open and create sessions

To open an existing session, use any of these:

- Click its row in the sidebar.
- Press Cmd-K and pick it in the palette; see [Commands](commands.md).
- Run `ev view open ID` in a terminal; see [Viewer overview](README.md).
- Press Cmd-J to jump to the next session that needs you. When none does,
  the viewer reports `Nothing needs you`.

To create a session:

| Start from | What you get |
| --- | --- |
| Cmd-N, **New**, or **Go > Home** | The new session page: a message box that asks "What would you like to do?". Type `@` to add a project, a directory, or working copies. Use [Sources](session-sources.md) for named Git, GitHub PR, or Jira inputs. `/plan` or `/goal` and a space turn the box into that mode, as in a session. Opening the page creates nothing on a server; choose **Start** or send a message to create a session. |
| Cmd-Shift-N, or **More > New in directory...** | The new directory session page. Choose the machine, then **Start without a project** (the session gets its own persistent folder on that machine) or enter an absolute path, or one under `~`, and choose **Start in directory**. |
| `ev view DIR` in a terminal | A session on the local server in `DIR`. |

**New** carries the current project and machine filters into the new
session page. While a server prepares a new session, the page lets you
write the first message at once. See [Composer](composer.md) for the
message box and [Sessions](../sessions.md) for the CLI equivalents.

The folder of a session started with **Start without a project** is
`sessions/general/SESSION_ID` in the state directory of the server that
runs the session: `~/.local/state/ev` on that machine unless `EV_STATE`
names another. The server creates it with mode `0700`. ev never removes
it: the folder and its files stay after you archive and after you delete
the session, so remove it yourself when you no longer need them.

## Tabs

Every open conversation has a tab. The workbench also holds file,
terminal, Changes, Home, and Settings tabs. Opening an existing tab focuses
it. See [Documents](documents.md), [Terminal](terminal.md), and
[Panels](panels.md) for the views available from a session.

| Action | Default key |
| --- | --- |
| Next tab, previous tab, across all columns | Cmd-Shift-] and Cmd-Shift-[ |
| Tab 1 to 8 of the focused column | Cmd-1 to Cmd-8 |
| Last tab of the focused column | Cmd-9 |
| Move the tab left or right in its column | Cmd-Alt-Shift-Left and Cmd-Alt-Shift-Right |
| Close | Cmd-W |
| Reopen the tab closed last | Cmd-Shift-T |

Cmd-W closes the most specific thing in focus: a terminal, file, or
Changes tab first, then an open draft editor, then the conversation's tab. Closing a
conversation's tab keeps the conversation. Closing a terminal tab ends
that terminal. The viewer remembers the last 12 tabs you closed for
**Reopen Closed Tab**.

At most 12 conversations stay open. When you open a 13th, the viewer
closes the one used longest ago that is not visible in a column and holds
no local work, such as an unsent draft. If every candidate is busy, the
limit gives way and the viewer keeps them open.

Back (Cmd-[) and Forward (Cmd-]) step through the sessions and pages you
visited; the viewer keeps up to 32 earlier visits.

## Columns

A pane shows one tab at a time. Panes can sit side by side or stack.
When the layout cannot fit its minimum pane sizes, scroll horizontally or
vertically to reach the rest.

Drag a tab onto a pane's center to append it, or near an edge to split the
pane in that direction. A pane cannot split its only tab from itself.
Press Esc to cancel a drag. Drag a divider to resize its two neighboring
panes. Keyboard pane navigation visits each row from left to right and
stacks from top to bottom, including offscreen panes.

The pane commands also move and reorder tabs, focus neighboring panes,
resize, swap, and merge panes. See [Commands](commands.md) for shortcuts.

## Sidebar and inspector widths

Drag the sidebar's edge to resize it between 200 and 480 points. Drag it
below 150 points to hide it; reopening restores its previous width. Cmd-B
toggles the sidebar. Details and other secondary views use tabs instead of
a resizable inspector.

## What persists

The viewer keeps its own state in small files in `$EV_STATE`
(`~/.local/state/ev` by default), beside the local server's socket. None
of it is session data; the server's journal remains the only record of a
session.

| File | Holds |
| --- | --- |
| `view-layout.json` | Sidebar width and visibility. |
| `view-workbench/workbench.json` | The split tree, columns, their widths and tabs, the focused tab, and for each open session its scroll position, folds, pending attachments, and unsent draft. It also stores the viewer-wide [Compact](feed.md#activity-groups) preference. Group folds from a previous bulk setting are dropped on restore. |
| `view-workbench/draft-payloads/` | New composer drafts, stored separately as private UTF-8 files. |
| `view-seen.json` | What you last saw of each session, for unread marks. |
| `view-placement.json` | The machine you last chose for each project. |
| `view-shortcuts.json` | Changed key bindings; see [Commands](commands.md). |
| `view-reviews/` | Draft review comments, per session; see [Feed](feed.md). |
| `view-fork-intents/` | Forks that are not finished yet, so that the viewer can retry them; see [Forks](forks.md). |

The viewer saves the workbench within 750 ms of a change and restores it
at the next launch. Terminal tabs restore by identity. Git Changes tabs
restore their selected checkout. Individual commit tabs restore their
repository and commit ID. File tabs restore and read their content when
first shown.

Each new composer draft can hold up to 1 MiB of UTF-8 text. The workbench
references a draft only after the draft file is durable, and the workbench
metadata still has a 4 MiB encoded limit. If a draft write fails, its last
saved version remains available and other drafts can still save. Quit and
non-resident Close wait for the save result; on failure they keep the window
open so you can copy or edit the text and retry. The normal Quit callback
waits synchronously even though the file work runs off the UI thread.

Desk can still read inline and legacy recovery drafts. Viewers without
support for draft payload references cannot read new workbench files.
Desk retains older payloads; it does not automatically delete them. An
unreadable workbench starts without saved tabs and reports the error on
standard error. It is moved aside before the next successful replacement.

When using a historical viewer, keep a separate state directory. Older
viewers may not understand newer workbench records.
