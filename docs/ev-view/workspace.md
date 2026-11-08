# The viewer workspace

This page explains how the viewer window is organized: the sidebar and its
attention marks, the panes and tabs of the workbench, the crumbs of the
session bar, where new sessions run, and how a new session is created. You
will learn which module owns each region and which state survives a restart.
[Architecture](architecture.md) explains where the data comes from;
[Commands](commands.md) lists every shortcut and palette action.

## The window at a glance

`ev-view` opens one main window per process
([main.rs](../../crates/ev-view/src/main.rs)): 1440 by 900 points, centered,
with a transparent title bar. `setup` turns off AppKit's automatic window
tabbing because the viewer has tabs of its own. Settings opens inside the main
window when there is one, and as a separate Settings window otherwise, as with
`ev-view settings` ([settings.rs](../../crates/ev-view/src/settings.rs)).

The schematic below shows the regions with two columns open. It is not to
scale and omits controls.

![Schematic of the ev-view window regions](../images/ev-view-window.svg)

[frame.rs](../../crates/ev-view/src/root/frame.rs) builds the frame as one
row: the sidebar, the main pane, and a resize edge between them. Layers drawn
over the row include the notification bell and
center, toasts, context menus, the delete dialog, the recovery
panel, the command palette, and machine connection. The sidebar and the empty
main pane are cached `Part` views: they redraw when `Root` changes, not on
every frame of an animation elsewhere.

The main pane shows the first of these that applies
(`conversation_pane` in `frame.rs`): the archive review; a "Restoring
workbench..." placeholder while the workbench loads; Settings, which is a
flag on `Root` (`settings.visible`) rather than a page; a `Page` (a machine,
setup progress, a new session draft, and the other variants in
[open.rs](../../crates/ev-view/src/root/open.rs)); the workbench columns; a
lone session view; and, with nothing open, the empty state
([empty.rs](../../crates/ev-view/src/root/empty.rs)). So Settings or a page
covers the workbench without closing its columns.

## Pane sizes

[layout.rs](../../crates/ev-view/src/layout.rs) keeps one `Panes` global,
shared by every session and saved to `view-layout.json`:

| Pane | Default width | Bounds | Toggle |
| --- | --- | --- | --- |
| Sidebar | 272 | 200 to 480 | `ToggleSidebar` (Cmd-B) |
| Inspector | 280 | 220 to 640 | `ToggleInspector` (Cmd-R) |

Dragging either edge below 150 hides the pane but keeps the width the drag
started from for when it shows again. An inspector drag never leaves the
transcript under 420, and a double click on the sidebar edge resets it. The
record is written when a drag ends and on each Cmd-B or Cmd-R toggle. While
the sidebar is hidden, each page's top bar leaves room for the window
controls (`chrome_inset`).

## The sidebar

The sidebar has one activity feed, not duplicate project and machine trees.
[session_list.rs](../../crates/ev-view/src/root/session_list.rs) builds plain
`Side` values; [sidebar.rs](../../crates/ev-view/src/root/sidebar.rs) draws
only visible rows in a virtual list. Preparation rows come first, followed by
one row per `(machine, session id)` and any listing errors. The Archive footer
opens the separate retained-record library.

[session_filters.rs](../../crates/ev-view/src/root/session_filters.rs) provides
search, machine and project filters. They combine with AND semantics; search
matches all tokens across the title, machine and project label. Clear resets
all filters. The single-line query scrolls horizontally to keep the caret
visible. Catalog projects remain selectable even without sessions.

**New** seeds the selected project and machine without creating a server
session. An unavailable combination is refused, not silently rerouted. A
populated draft is retained rather than overwritten by new filter context.
**More** opens directory creation, project management, Settings, Connect,
Archives and machine details. With a catalog project selected, it also offers
**Archive selected project**, which captures scope and asks for confirmation
before any catalog mutation. Assign an existing session through its context
menu; its project association changes without moving workspace files.

Only delegated subagents nest under their owners, to depth 3
([ancestry.rs](../../crates/ev-view/src/root/ancestry.rs)). Forks are independent
sessions. An open branch shows three descendant rows, then **View more (N)**;
**View less** restores the preview without changing the active session.
Opening a child reveals its branch. Hidden attention contributes to the owner's
textual status. Machine-only filtering keeps folds and previews; search and
project filters show all matching children without fold buttons. Clearing them
restores stored folds and previews. Archived owners and their
delegated history appear in Archives, not the live feed. Independent live forks
stay live. Archive and deletion follow ownership, not fork provenance.

[activity.rs](../../crates/ev-view/src/root/activity.rs) ranks waiting approvals
and questions, running work, unread results/failures, then quiet sessions.
Within a tier, it uses the latest created/started/ended timestamp, then machine
and id. Generic updates and streamed text do not promote rows. An active child
promotes its whole branch. Pointer presence or list keyboard focus holds the
identity order while metadata refreshes; leaving both resumes activity order.
Up/Down selects a visible row, Enter activates it, and Escape leaves the list.
A listing refresh preserves the scroll anchor by identity, not row index.

Hover and context-menu actions use
[card.rs](../../crates/ev-view/src/root/card.rs). Review records open Archives;
ordinary sessions open the conversation. A removed held-click target must not
activate a replacement. Opening a hidden session clears only filters that
exclude it. None of these navigation actions bypass an in-flight archive guard.

The Back, Forward, and Home controls above the list walk window history
([history.rs](../../crates/ev-view/src/root/history.rs)), up to 32 visits.
History records destinations (Home, a session, a machine, a page), not old
workbench layouts.

## Attention marks

[attention.rs](../../crates/ev-view/src/attention.rs) turns a listed session
into one `Mark`, most pressing first:

| Mark | When | Sidebar status |
| --- | --- | --- |
| `Approval` | An approval waits | Approval |
| `Question` | A question waits | Question |
| `Unread` | A turn finished since this viewer last showed the session | New result |
| `Running` | A turn runs | Working |
| `Failed` | The last turn failed | Failed |
| `Quiet` | Idle and seen, or closed | None |

Approval, question, and unread marks "need you" (`Mark::needs_you`).
Subagents never count as unread; their results belong to the parent. `Seen` records what this viewer
showed in `view-seen.json`, so unread marks survive a restart.
`NextNeedingYou` (Cmd-J) opens the next session whose mark needs you, or
reports "Nothing needs you".

Sidebar status text does not animate; offline machines show "Offline" instead.
Active work outranks failed turns in folded branches/previews, but a row's own failed turn still shows as Failed; generated blocked labels do not mark successful sessions as failed.

## Tabs, columns, and the workbench

Open conversations belong to the window, not to their sidebar groups
([tabs.rs](../../crates/ev-view/src/root/tabs.rs)). `Root.tabs` lists them in
the order you opened them, and `Root.retained` keeps a live `SessionView` for
each. At most 12 stay open (`MAX_TABS`): opening another closes the one used
longest ago that is not visible, not selected, and holds no local work such
as a draft or a send in flight. Closing a tab only detaches the viewer; the
session keeps running. Reopen Closed Tab remembers up to 12 closed tabs.

Where tabs appear is the `Workbench`
([workbench.rs](../../crates/ev-view/src/root/workbench.rs)): an ordered list
of `Column`s, each with an id, its tabs, its active tab, and a width (default
560, clamped to 400 to 1600), plus the `focused` tab. A tab lives in exactly
one column; `validate` repairs a restored record that breaks this. The
workbench also keeps `Group`s: a session's context dock, a bounded preview of
another session shown without a tab ([context_dock.rs](../../crates/ev-view/src/session/context_dock.rs)).

The window actions map onto small `Workbench` operations:

| Action (default key) | Effect |
| --- | --- |
| Move Session Beside (Cmd-Alt-Right) | `beside`: move the tab into the next column, creating one if needed. |
| Move Tab to Next/Previous Column (Cmd-Ctrl-Alt-Right/Left) | `move_to_column`: move the focused tab, wrapping around. |
| Move Tab Left/Right (Cmd-Alt-Shift-Left/Right) | `reorder` within the column. |
| Merge Pane (Keep Tabs) (Cmd-Alt-W) | `close_column`: move the column's tabs into its neighbor. |
| Swap Panes (Cmd-Alt-S) | Swap the focused column with the next one. |
| Widen/Narrow Pane (Cmd-Alt-= / Cmd-Alt--) | Change the focused column's width by 40. |
| Focus Next/Previous Pane (Cmd-Alt-] / Cmd-Alt-[) | `adjacent`: select the active tab of the neighboring column. |

A tab dropped on a pane's bar, strip, or middle third calls `place_in_column`;
its outer thirds call `split_with`, a new column on that side (half the width,
400 at least), dimmed while dragging. A fork uses `open_right`, keeping focus.

[workbench_ui.rs](../../crates/ev-view/src/root/workbench_ui.rs) draws the
columns. With one column, the active session view fills the main pane and
draws its own inspector; a tab strip shows only when the column has more than
one tab or a file tab. With several columns, the row scrolls horizontally,
each column has its own tab strip, and the inspector of the focused session
sits once at the right edge.

A session view ([session.rs](../../crates/ev-view/src/session.rs)) stacks
its bar, tab strip, goal line, timeline strip, transcript (or Changes, or a
file pane), and composer, with the inspector to the right. [Feed](feed.md)
and [Panels](panels.md) describe these parts.

The workbench, each surface's local state, and composer drafts are restored
at startup through the workbench store; see
[What the viewer stores locally](architecture.md#what-the-viewer-stores-locally).
If another viewer process owns the store, this window says so and keeps its
drafts in recovery files.

## Crumbs

The session bar starts with crumbs ([crumbs.rs](../../crates/ev-view/src/crumbs.rs)):
the project, the sessions that delegated this one (outermost first), and the
session's own title. `trail` in [listing.rs](../../crates/ev-view/src/root/listing.rs)
climbs subagent `parent` links across machines; forks have no such link, so
their sources never show as crumbs. A parent no machine lists still appears
as a short-id crumb, and the climb stops there, as it does at a cycle. The
project shown is that of the outermost listed parent; ancestry keeps the
branch together when no display filter excludes its members.

Clicking the project reveals it in the sidebar (`Reveal::Project`), and
clicking a parent opens it. With more than one parent, all but the nearest
fold into a "..." crumb that expands on click; when the bar is too narrow
(`fits` estimates label widths), all parents fold.

## Projects and placement

A project is organizational: a name and an optional description, with no
repository or directory attached ([work_project_manager.rs](../../crates/ev-view/src/work_project_manager.rs)).
Each server keeps its own catalog (`ev_client::WorkProject`), and **Manage
projects** in More edits it. The sidebar filters sessions by `project_id`
(`project_key` in [listing.rs](../../crates/ev-view/src/root/listing.rs)).

[placement.rs](../../crates/ev-view/src/placement.rs) decides where a new
session in a project may run, using only the projects each machine offers and
machine health from the last listing. No repository or directory discovery is
involved. `place` ranks online machines that offer the project by:

1. Enough memory: under 1 GiB available is a last resort (`MIN_FREE`).
2. Load per CPU, in steps of 0.25 (`LOAD_STEP`), unknown load last.
3. The machine you last chose for this project.
4. Name.

Auto is the best-ranked machine. A project that no online machine offers has no
Auto choice.
Existing `view-placement.json` preferences remain advisory ranking hints.
[place.rs](../../crates/ev-view/src/root/place.rs) refreshes placement facts from
the last listing for empty-state creation. The sidebar has no placement menu;
use its machine filter to seed an explicit machine in a new draft.

## Starting a new session

New Session (Cmd-N), Home, and the sidebar's **New** button open the same
retained [draft page](../../crates/ev-view/src/new_session.rs). Opening it creates
nothing on a server; sidebar filters seed the project and machine. The draft
can reference a project, a Git copy (endpoint, branch, optional full commit),
a local folder copy (local socket only), or previous work from a closed session.

Use **@ > Use existing directory...** to work in one existing directory on
the selected server. Enter an absolute path, `~`, or `~/...`; the server
expands its own HOME. Relative paths and `~user` are invalid. Paths retain case,
spaces and Unicode. Use the explicit field for spaces; Enter confirms and
Escape retains the path for reopening on the same server. Without spaces,
accept the `@dir:~/work/repo` suggestion. Raw text alone does not select cwd.
One project tag may group the session. Files are used in place, without mkdir,
copying or cloning. Copied inputs and managed output volumes are unavailable;
ordinary attachments and file creation still work. Context pins the server.
Accepted labels remain in the first message, including a directory-only message;
this does not open an empty session without a first input.

When you send, the page emits `Submit` and `Root::start_setup_with_origin`
creates a `Setup` ([starting.rs](../../crates/ev-view/src/root/starting.rs)).
The setup's id is the creation request's id, so a retry reaches the same
session instead of making a second one. The exception is correcting the
directory of a failed plain setup: `take_path` gives it a new id, so a
session the failed request made after all cannot answer for the new
directory. `attempt` runs `Client::create` (or `create_volume_session` when
inputs are copied) on the background executor. If the setup page is out of
sight, `send_first` then submits the first message; if it shows, the session
opens and its own box sends it.

The states are the `State` enum of a setup, shown as a row at the top of the
sidebar while it lasts. This diagram simplifies `send_first`,
`send_origin`, and `settle`:

```mermaid
stateDiagram-v2
  [*] --> Running: create request
  Running --> Sending: session exists
  Running --> Failed: create failed
  Running --> Stopped: cancelled
  Sending --> Ready: sent while out of sight
  Sending --> [*]: sent, session opens
  Sending --> Failed: upload or send failed
  Failed --> Running: Retry
  Stopped --> Running: Retry
  Ready --> [*]: you open it
```

Retry continues under the same id; once the session exists, it only resends
the first message. A cancelled attempt that the server completed anyway
stays on the server, and discarding a setup forgets the viewer's draft but
deletes nothing a server made.

## Directory sessions

The separate New Directory Session (Cmd-Shift-N) or **More > New in directory**
form also selects an existing directory, without project provisioning
([directory_session.rs](../../crates/ev-view/src/directory_session.rs)).

From a terminal, `ev view DIR` creates and opens a local session; see [Launch the viewer](README.md#launch-the-viewer).

## Pitfalls

- Do not key UI state on sidebar row indexes across listings; rows are
  rebuilt from each listing. Use `(machine, session id)` keys, as `Workbench`
  and `Seen` do.
- Tab eviction (`trim_tabs`) skips visible, selected, and docked tabs and
  tabs with local work, and it only closes tabs; it never closes a session.
- Placement is advisory and comes from the last listing; the server still
  decides whether a session can start.
