# Workspace

The workspace is the viewer's main window: a sidebar that lists sessions,
and a middle area of columns and tabs that shows them. Read this page to
find a session, open several side by side, start a new one, and learn what
the viewer remembers between launches.

The smallest example: run `ev view`, click a session in the sidebar to
open it in a tab, and press Cmd-N to start a new one. A session is one
unit of agent work that lives on an ev server. Tabs only show sessions:
closing a tab, or quitting the viewer, does not stop or archive one.

```text
+-----------+--------------------------+----------------+-----------+
| Sidebar   | Column 1                 | Column 2       | Inspector |
|           | [tab A] [tab B]          | [tab C]        |           |
| Sessions  |                          |                |           |
| filters   | conversation of tab A    | conversation   | details   |
| rows      | message box              | of tab C       |           |
+-----------+--------------------------+----------------+-----------+
```

The sketch above is an illustration of the layout, not a screenshot.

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
3. Sessions with an unread finished turn or a failed last turn.
4. Everything else.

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

Rest the pointer on a row to see its hover card. The card shows what
waits, with buttons to approve, deny, or answer without opening the
session. Right-click a row, or a tab, for the context menu:

| Item | Shown when |
| --- | --- |
| Open, Rename, Copy Session ID | Always. |
| Copy Session Directory | The session is listed; dimmed if its directory is unavailable. |
| Approve, Deny | An approval waits. |
| Answer "..." | One single-choice question waits. |
| Stop | A turn is active. |
| Mark as Read, Mark as Unread | The session is not a subagent and has an unread or finished turn. |
| Archive | The session is not closed. A closed session whose workspace cleanup is unfinished shows **Retry archive cleanup**. |
| Move to project... | The session can move to another project. |
| Open Beside, Move Tab Beside | Always; the label depends on whether a tab is open. |
| Merge Pane (Keep Tabs), Swap Panes | The session has an open tab. |
| Next Needing You | Always. |
| Delete... | The session is closed. |

An action that takes control from another client asks for a second click
first: the item reads `click again to take control`. **Delete...** removes
a closed session for good, after a confirmation.

**Copy Session Directory** copies the absolute working directory unchanged,
using the pod workspace for sessions that have one. The path belongs to the
session's machine, which can differ from the viewer's. Copying an ID or
directory does not take control. An unlisted restored tab's session actions
are limited to **Copy Session ID**; its directory can still be copied from
Details when recorded in its transcript.

## Projects

A project is a name and a description that groups sessions. It does not
imply a repository or a directory. A root session belongs to a project
through an explicit association. Its subagents inherit that grouping;
sessions without an effective association appear under
**Unassigned** in the project filter.

- **More > Manage projects...** opens the project catalog.
- **Move to project...** in a row's context menu changes a session's
  project.
- **More > Archive selected project...** appears while the project filter
  selects a project.

## Machines

The viewer talks to the local ev server and to every machine that server
knows about. It lists sessions every 5 seconds and looks for machines
every 60 seconds. **More** has one **Machine: NAME** entry per machine,
which opens that machine's page in the middle area, and **Connect
machine...**, which sets up a machine over SSH. See
[Remote work](../remote.md).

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
| `/new` in a session's message box | A session in the same directory as the current one. |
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

Pages such as a machine page or the project catalog replace the
conversation in the middle area. Esc closes the page and returns to the
conversation you used last.

## Tabs

Every open conversation has a tab. New Files, Details, and
[Terminal](terminal.md) tabs open in the column to the right of their
conversation. The viewer creates that column when needed. Opening an
existing tab focuses it in its current column.

[File](documents.md) and [Changes](panels.md#changes) tabs open in the
focused column. Changes stays open when you close the conversation.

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
no local work, such as an unsent draft.

Back (Cmd-[) and Forward (Cmd-]) step through the sessions and pages you
visited; the viewer keeps up to 32 earlier visits.

## Columns

A column shows one of its tabs at a time, so several columns show several
sessions side by side. Columns are between 400 and 1600 points wide; a new
column starts at 560. When the columns do not fit, the middle area scrolls
sideways.

| Action | Default key | Effect |
| --- | --- | --- |
| Move Session Beside | Cmd-Alt-Right | Moves the focused tab to the next column, and creates that column if the tab is in the last one. |
| Move Tab Beside | Cmd-Alt-Up | Same effect as Move Session Beside. |
| Move Tab to Next or Previous Column | Cmd-Ctrl-Alt-Right, Cmd-Ctrl-Alt-Left | Moves the focused tab one column over, wrapping at the ends. With one column, creates a second. |
| Focus Next or Previous Pane | Cmd-Alt-] and Cmd-Alt-[ | Moves focus to the neighboring column. |
| Widen or Narrow Pane | Cmd-Alt-= and Cmd-Alt-- | Changes the focused column's width by 40 points. |
| Swap Panes | Cmd-Alt-S | Swaps the focused column with the next one. |
| Merge Pane, Merge Pane (Keep Tabs) | Cmd-Alt-Down, Cmd-Alt-W | Removes the focused column and moves all its tabs into the neighboring column. |

You can also drag. Drop a tab on the middle third of a column to move it
into that column. Drop it on the left or right third to give it a new
column on that side, half as wide as the column you dropped it on. Drag
the edge between two columns to resize them.

## Sidebar and inspector widths

Drag the sidebar's edge to resize it between 200 and 480 points (272 by
default). Drag the inspector's edge to resize it between 220 and 640
points (280 by default). Dragging either below 150 points hides it; it
returns at its earlier width. Cmd-B toggles the sidebar and Cmd-R toggles
the inspector. [Panels](panels.md) describes the inspector.

## What persists

The viewer keeps its own state in small files in `$EV_STATE`
(`~/.local/state/ev` by default), beside the local server's socket. None
of it is session data; the server's journal remains the only record of a
session.

| File | Holds |
| --- | --- |
| `view-layout.json` | Sidebar and inspector widths and visibility. |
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
unreadable workbench is moved aside before the next successful replacement.

When using a historical viewer, keep a separate state directory. Older
viewers may not understand newer workbench records.
