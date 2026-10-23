# Work with several sessions

The workbench shows full conversations in peer columns. Each column has its
own tabs, transcript, and message box. Sessions can belong to different
projects or machines. The inspector on the right follows the focused session,
including a companion or subagent.

Click a session surface to focus it. Background answers, questions, and
approvals do not move the keyboard focus. Check the focused session before
sending input or using a session action.

## Layouts

These native macOS captures use synthetic sessions and saved layout fixtures.
They illustrate presentation; routing and lifecycle checks run separately.

Two full conversations, with the inspector following the focused pane:

![Two project sessions in peer columns](images/split-screen/S02-peers-right-light.png)

A tool-free side conversation beside its source:

![A recorded aside in the companion area](images/split-screen/S06-aside-light.png)

[Three columns](images/split-screen/S03-three-columns-light.png) and
[dark companion](images/split-screen/S06-aside-dark.png).

## Arrange peer columns

Use **Go > Move Session Beside** or Cmd-Alt-Right to move the focused
session into a new column. Opening an already visible conversation reveals
its existing surface instead of creating a second editor for it.

- Drag a column's right divider to resize it. **Widen Pane** and **Narrow
  Pane** provide keyboard alternatives.
- Use **Focus Next Pane** and **Focus Previous Pane** to move between
  columns. Tab shortcuts operate within the focused column.
- Use **Move Tab Left** or **Move Tab Right** to reorder the current column.
- Use **Move Tab to Next Column** or **Move Tab to Previous Column** to
  transfer a tab between columns. Tab arrangement uses these menu actions
  and shortcuts; dragging tabs between columns is not supported.
- **Close Column (Move Tabs)** moves its tabs into a neighboring column. It
  does not stop their sessions.

Columns keep a minimum readable width. When they no longer fit, scroll the
central workbench horizontally. The project sidebar and inspector remain
outside that scrolling area. Cmd-B and Cmd-R hide or show those sidebars.

## Ask beside the main conversation

A companion pane is a layout position, not the [background companion](../README.md#routines)
that maintains a session's briefing. Opening a pane does not enable background
observation. Tool-free `/btw` conversations do not receive live observations.

`/fork` opens an independent conversation through the last recorded message.
The new conversation opens beside its source. Both conversations can run
normal tools, and their files remain shared; forking does not copy or roll
back a workspace.

`/btw QUESTION` starts a recorded, tool-free side conversation. Its question
and reply appear in a context dock above the main conversation's message box.
The main conversation keeps keyboard focus, and its message box still steers
the main task. Code fences and other Markdown render inside the preview.

Select **Open** in the dock to read the full conversation or ask a follow-up
in its own message box. Select the dock's **Hide preview** control to dismiss
only the preview; this does not stop or archive the conversation. You can
reopen it from the companion link. Long replies have a bounded preview; small
session surfaces show the question and controls without the reply body.

The aside's inherited context stays fixed at creation. Later messages in the
source are not synchronized, and the source never receives the aside's
questions or answers automatically.

These native macOS captures use synthetic conversations in a private scratch
install. The dock shares one outline with the main input:

![Context dock with a rendered answer above the main input](images/context-dock-light.png)

[Dark appearance](images/context-dock-dark.png) and
[a narrow window](images/context-dock-narrow.png).

A side conversation cannot inspect files, run tools, delegate work, or
continue an inherited goal. Unread skill files are not available to it. It
works with supported native providers; an older server must be upgraded to
support recorded asides. It never falls back to an unrestricted fork.

The companion bar appears only when the group has a companion. It contains
companion links and controls to collapse the companion, swap its visual
position with the source, or promote it into a peer column. These actions
keep its session ID, history, and editing state. Promotion does not grant
tools to a `/btw` conversation.

## Follow subagents

A parent with subagents keeps its composer at the bottom, without a subagent bar:

![Parent conversation with a subagent in the sidebar and no bottom bar](images/split-screen/subagents-parent-no-bar.png)

Open a subagent through its existing session links or the project sidebar.
It opens in the focused pane, not a dedicated right-hand pane. If its
conversation is already visible, opening it reveals that surface instead of
creating a second editor.

The same sidebar navigation works with either column focused:

![Subagent opened in the focused left column](images/split-screen/subagents-focused-left.png)

![Another subagent opened in the focused right column while the left stays unchanged](images/split-screen/subagents-focused-right.png)

These three captures show native macOS interactions with synthetic sessions in
private state. The sidebar clicks open each child after focusing its destination
column; no provider or remote service is used.

A subagent has its own message box and inspector content. Existing
session-control safeguards still apply when steering it. Use the peer-column
actions to arrange it beside another conversation. Changing its placement
does not stop its work or change its parent relationship.

## Close a surface without losing work

| Action                                | Ordinary conversation or child             | `/btw` conversation                             |
| ------------------------------------- | ------------------------------------------ | ----------------------------------------------- |
| Close its tab or companion            | Hide the surface; keep the session running | Finish the current answer, then archive         |
| Close another session's owning group  | Hide that group's surfaces                 | Preserve the aside for reopening with its owner |
| Close a column                        | Move its tabs into a neighbor              | Move it; do not archive                         |
| Collapse the companion               | Preserve the hidden state                  | Preserve the hidden state                       |
| Quit the viewer                       | Leave sessions running                     | Leave an open aside available for restoration   |

An accepted aside-close request is irreversible. It rejects new input and
queued follow-ups, lets the current answer settle, and archives its history.
A failed or interrupted answer also settles the turn. A viewer disconnect
cannot cancel an accepted close request. An offline or refused close remains
visible as pending or failed until it can be reconciled.

Reopening an archived aside shows its history; it does not restart execution.
Archival of an aside never deletes the source workspace. Permanent deletion
is a separate action, not a consequence of resizing or hiding a surface.

## Restore the workbench

The viewer stores placement and local editing state under
`$EV_STATE/view-workbench`, separate from session event logs. Restoration does
not send a draft, upload a file, or resume an interrupted model turn.

Composer text, uploaded attachment references, selected tabs, companion
placement, and reading positions can be restored. Incomplete uploads require
explicit retry or file selection. Missing sessions or machines must not be
replaced by an unrelated conversation.

Drafts that exceed the inline storage limit use private recovery files rather
than truncation. **Recovery Drafts** exposes explicit recovery and discard
controls. A second viewer cannot overwrite the first viewer's shared
workbench; it keeps separate recovery drafts and reports the limitation.

A clean quit flushes local editing state. After a crash, recovery is limited
to the latest completed disk write. Unsaved file edits keep their existing
quit safeguards; the workbench record is not a backup of workspace files.

## Keyboard reference

Defaults can be changed under **Settings > Shortcuts**.

| Shortcut                                 | Action                                    |
| ---------------------------------------- | ----------------------------------------- |
| Cmd-Alt-Right                            | Move Session Beside                       |
| Cmd-Alt-\] / Cmd-Alt-\[                  | Focus next / previous peer pane           |
| Cmd-Alt-Shift-Left / Cmd-Alt-Shift-Right | Reorder tabs in the current column        |
| Cmd-Ctrl-Alt-Left / Cmd-Ctrl-Alt-Right   | Move tab to previous / next column        |
| Cmd-Alt-= / Cmd-Alt--                    | Widen / narrow pane                       |
| Cmd-Alt-W                                | Close column and move its tabs            |
| Cmd-Alt-S                                | Swap companion placement                  |
| Cmd-Alt-Up                               | Promote companion into a peer column      |
| Cmd-Alt-Down                             | Collapse companion                        |
| Cmd-Shift-\] / Cmd-Shift-\[              | Next / previous tab in the focused column |
| Cmd-W / Cmd-Shift-T                      | Close / reopen a tab                      |
