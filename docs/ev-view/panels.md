# Panels

The viewer, ev's macOS desktop app, shows sessions: units of agent work
owned by the ev server. Each session's [Feed](feed.md) is a scrolling record
of its work. Panels are pages, panes, and overlays for managing machines
and projects and reviewing work and results. Read the
[Viewer overview](README.md) and [Workspace](workspace.md) first.

| Surface | Kind | Reached from |
| --- | --- | --- |
| Machine page | Page | Sidebar **More** menu, command palette |
| Connect a machine | Modal overlay | Sidebar **More** menu, new-session form |
| Projects | Page | **More** > **Manage projects...** |
| Memory | Panel and page | Inspector, machine page, notification |
| Settings | Page or window | Cmd-, or app menu, `ev-view settings` |
| Notifications | Bell, center, toasts | Top bar bell |
| Archive library | Page | Sidebar **Archive** row, **More** > **Archives...** |
| Archive review | Page | **Review this archive** in the library, blocked archive, archiving a project |
| Changes | Pane | Cmd-Shift-C, `/changes`, session bar |
| Review comments | Comment input and cards | Hover button on a comment target |
| Inspector | Right pane | Cmd-R, **View** menu |
| Timeline | Panel | Session bar **Timeline**, `/timeline` |
| Jev verdicts | Line under a turn | Automatic |

## Machine page

A machine is a reachable host running an ev server. Its page shows the
server build, a **Refresh** button, load and memory with sparklines, disk
usage, session counts, providers, call metrics, activity, working
directories, running commands, memory facts, and sessions grouped by
project, 25 per page. Open it from the sidebar **More** menu or command
palette. The page lives in [machine.rs](../../crates/ev-view/src/machine.rs).

Only an open machine page polls health, every 3 s. Failed polls keep the
last good data and mark it stale or disconnected. **Configured providers**
shows configuration only, not verified credentials or connectivity. The
polling loop lives in [feed.rs](../../crates/ev-view/src/feed.rs).

**Provider calls** offers **15m** and **1h** windows with **p50**, **p95**,
and **p99** columns: the 50th, 95th, and 99th percentile durations. It counts
model calls made by ev's own tool loop, including retries and compaction
(shortening older context to fit the model's window), not sessions using
a hosted runtime such as Claude Code. A p95 value needs 20 successful calls
and a p99 value needs 100. The rolling p99 line, which tracks that percentile
over time, has gaps where samples are missing or dropped for capacity. See
[provider_metrics.rs](../../crates/ev-view/src/machine/provider_metrics.rs).

The read-only **Projects** table lists working directories, branch, ahead
and behind counts, changes, and session counts, not the labels managed in
[Projects](#projects). See [projects.rs](../../crates/ev-view/src/projects.rs).

**Running commands** groups live shell work by session. Expand a command
for its process ID, memory, CPU time, and command preview. Its actions open
the session; they do not signal or stop processes. See
[processes.rs](../../crates/ev-view/src/processes.rs).

## Connect a machine

Choose **More** > **Connect machine...** or use the connection controls on
the new directory-session form. The overlay accepts a Secure Shell (SSH)
alias or `user@host`. **Advanced** exposes a connection name, SSH config
path, and remote socket. Suggestions come from your local SSH config;
the viewer contacts no host until you connect.

**Connect** checks the remote without changing it. Setup requires a separate
**Install and start** or **Start Ev** confirmation. Enter in a field cannot
approve setup, but activating a focused confirmation button can. Escape or
a backdrop click closes the overlay, except while saving the connection.

The viewer saves an SSH worker entry only after verifying the connection;
[Machines](../remote.md#machines) explains that settings entry. If the
initial setup reply is lost, the viewer looks up the operation by ID
rather than submitting it again. Running operations poll every 500 ms
with a 240 s deadline. A timeout warns that setup may have completed;
check the host before retrying. See
[connect_machine.rs](../../crates/ev-view/src/connect_machine.rs).

## Projects

A project is an organizational label, not a repository or directory.
Read [Workspace](workspace.md) for how projects organize sessions. Choose
**More** > **Manage projects...** to edit names and optional descriptions in
[work_project_manager.rs](../../crates/ev-view/src/work_project_manager.rs).

Each machine keeps its own catalog. Select one with the machine buttons;
you cannot switch while a draft or request is pending. **New project**
starts a draft. An archived entry has an **(archived)** suffix and offers
**Restore project** when you open it.

**Delete** then **Confirm delete** removes a project. Saves use conditional
writes and re-list the catalog. A failed save keeps your draft, and a
concurrent change is reported rather than overwritten. Quitting with an
unsaved project draft opens the page and offers **Cancel** or **Quit Anyway**.

## Memory

The memory panel lets you add, move, and forget saved facts, and accept or
reject proposed facts. Read [Memory](../memory.md) for the memory model.
Find it under **Memory** in the session inspector (including project facts)
and machine page, or on a project page opened from a notification.

Machine and project panels initially show at most 40 facts before
**Show N more**, where N is the hidden count. The session inspector starts
with three facts per open group, keeping a fact you are editing or just
changed visible past that limit. Project groups start open; others closed.
**Remember something** adds a fact; **Undo** lasts 10 s after forgetting it.

Relevant changes and reconnects refresh facts after a 120 ms debounce. See
[memory.rs](../../crates/ev-view/src/memory.rs).

## Settings

Press Cmd-, or choose **Settings...** from the app menu. Settings uses the
main pane if a main window is open; otherwise it opens a standalone window.
`ev-view settings` forwards to a running viewer, or opens a standalone
window otherwise. See [settings.rs](../../crates/ev-view/src/settings.rs).

The tabs are **General**, **Providers**, **Defaults**, and **Shortcuts**.
**General** holds notification sounds and SSH workers.
Its **Dictation: On** or **Dictation: Off** toggle defaults to off; read
[Turning it on](dictation.md#turning-it-on) before enabling it.
**Providers** manages model-provider connections; read
[Connections and roles](../providers.md#connections-and-roles).
**Defaults** selects models for **Work**, **Background**, **Decisions**,
**Realtime**, and **Dictation**. The **Decisions** role turns on Jev, ev's
completion auditor (see [Jev verdicts](#jev-verdicts)); read
[Enable Jev](../decide.md#enable-jev). Connections and login are editable
only locally; remote defaults remain editable. See
[providers.rs](../../crates/ev-view/src/settings/providers.rs).

Local settings live in `$EV_HOME/settings.json`, defaulting to
`~/.ev/settings.json`. Saving updates changed keys through a temporary
file with mode `0600` and a rename, and checks for disk changes before
writing. Closing or quitting with edits asks you to keep editing or
discard. **Reload** with edits requires a second click to discard them.
See [store.rs](../../crates/ev-view/src/settings/store.rs).

## Notifications

A notification brings a server's question, approval request, memory
proposal, or Jev verdict to your attention; the viewer adds its own notices.
Click the top bar bell for the notification center: **Today** and **Earlier**
groups, **Mark all read**, and **All caught up** when empty. The bell caps
unread counts at **9+**. See [notify.rs](../../crates/ev-view/src/notify.rs)
and [center.rs](../../crates/ev-view/src/notify/center.rs).

Toasts show at most three notifications at once. Timed toasts last 6 s,
or 2.2 s after an answer; hovering or a background window postpones expiry.
A toast waiting for an answer has no expiry timer. Timed toasts give way
first; if every toast waits, the oldest leaves. See
[toasts.rs](../../crates/ev-view/src/notify/toasts.rs).

Toasts and the center let you answer questions without opening a session.
Notifications for the session visible in the active window are marked read
without a toast. Only one client (a program connected to the server, such
as the viewer or command-line interface) controls a session; others observe
it. If another client has control, answering a notification first asks you
to confirm; **Take control & send** then takes control and sends the answer.

## Archive library

The archive library searches retained records of archived or reviewed
sessions, independent of their workspace files. Open the sidebar
**Archive** row, choose **More** > **Archives...**, or select an archived
session. Search matches every word, case-insensitively, against title,
summary, labels, machine, and repository. See
[archives.rs](../../crates/ev-view/src/archives.rs).

Records offer **Full record**, **Execution timeline**, and review controls.
**Start from context** opens the new-session form with an editable summary
as reference and a warning that the old workspace may be gone. You must
submit the form to create a session.

Deleting selected records requires confirmation, then permanently removes
their journals (durable session records) and attachments, including archived
child sessions. A child is a session started by another through the
`subagent` tool (see [Subagents](../subagents.md)). An active child blocks
deletion of its tree. Workspace files remain. See
[delete.rs](../../crates/ev-view/src/root/delete.rs).

## Archive review

The archive review page lets you check the summary and labels the archive
library searches, and resolve anything blocking the archive before approval.
It opens when a blocker such as uncommitted changes stops an archive, when
you choose **Review this archive** in the library, or archive a whole project.
[Slash commands](commands.md#slash-commands) explains archiving and managed
workspace removal. Summary and labels are read-only for dirty workspaces,
approved reviews, and an approval whose reply was lost. See
[archive_review.rs](../../crates/ev-view/src/archive_review.rs).

**Discard permanently** discards uncommitted files and unpushed commits
for the named workspace; other workspaces require separate consent. Use
an unmodified mouse click, or focus the button and press Enter or Space
without modifiers or key repeat. A refreshed suggestion keeps your edited
summary. If an approval's reply is lost, the page keeps the exact summary
and labels for a retry and disables editing until you retry.

## Changes and diffs

Open Changes with Cmd-Shift-C, `/changes`, or the session bar, the strip of
controls along the top of the feed. Escape closes it. The pane lists edits
recorded by the session and its children, grouped by machine and directory,
with line counts and authors. It includes successful file-tool edits and
viewer edits, not files changed only by shell commands. See
[changes.rs](../../crates/ev-view/src/changes.rs).

**Net** shows a file's combined diff; **Steps** shows each recorded edit in
order with **Show in transcript**, which jumps to the edit in the feed.
Opening the pane asks the server of the session and each loaded child
session for its net diffs, even if it recorded no edits. See
[changing.rs](../../crates/ev-view/src/session/changing.rs).

Diffs show hunk headers and old and new line numbers. For similar modified
lines, they highlight the changed span between the unchanged start and end.
Previews longer than 11 lines show 10 before offering to expand; only visible
rows are drawn. See [diff.rs](../../crates/ev-view/src/diff.rs).

## Review comments

A review comment attaches to an anchor, a stable locator for a diff line
or range, answer block, prompt, tool call, test, plan step, or question.
Click the target's hover button to put the composer (the viewer's message
input) in comment mode. It shows the target, **Add comment**, and **Cancel**.
Your message draft stays intact; a marker stays at the source. Configured
send and interrupt keys add or cancel it. **Suggest edit** adds a diff-line
suggestion. Changes puts this input below the diff without closing the pane.
See [comments.rs](../../crates/ev-view/src/comments.rs).

Adding a comment saves a local draft, not a session message. Your next message
sends the drafts as one review, with an optional summary. The server records
comments at their anchors and sends their text, quotes, and suggestions to the model.

```mermaid
flowchart LR
  A[Comment at an anchor] -->|Add comment| B[Local review drafts]
  B -->|Send message with drafts| C[Review recorded by server]
  C -->|Display at anchors| D[Comments shared across viewers]
```

Drafts live in `$EV_STATE/view-reviews/` (default
`~/.local/state/ev/view-reviews/`), one file per machine and session.
`$EV_STATE` is ev's shared state directory. Removing all drafts removes
their file. See [review.rs](../../crates/ev-view/src/review.rs).

## Inspector

Toggle the right-hand inspector with Cmd-R or **View** > **Toggle Inspector**.
It has **Files** and **Details** tabs. **Details** shows session permissions,
start time, identity, usage, and foldable sections: **Goal**, **Summary**,
**Timeline**, **Plan**, **Instructions**, **Memory**,
**Activity**, **Linked sessions**, **Tools**, **Files**, and **Skills**,
where applicable. See [inspector.rs](../../crates/ev-view/src/inspector.rs).

**Linked sessions**, **Tools**, **Files**, and **Skills** start folded and
build no rows while folded. The inspector's open state and width persist in
`$EV_STATE/view-layout.json`. **Timeline** lists AI-written milestones:
short notes on key moments linked to the feed. It shows the latest four
until expanded and updates with the summary, unlike the [Timeline](#timeline)
timing panel. **Skills** uses the project and global catalog recorded at
session start, not disk contents. Each skill is a directory with a `SKILL.md`
the session can load; click a row to copy its path.

## Timeline

The timeline shows where a session's time went. Open it from the session
bar's **Timeline**, `/timeline`, or an archive timeline button. **Chart**
places turns on a time axis, with steps (model calls, tool calls, approval
waits, compaction, and child-session steps) beneath each. A turn runs from
model input to final reply. **Graph** sums time by activity, such as a tool
or model call. **Processes** shows shell processes and exit or tracking-lost
markers. See [flame.rs](../../crates/ev-view/src/flame.rs)
and [timeline.rs](../../crates/ev-view/src/timeline.rs).

Idle gaps longer than 60 s shrink to narrow breaks, so a long pause does
not flatten the work. One break is at most 6% as wide as the busy time;
all breaks together take at most 30%. Only an open panel builds the chart,
spreading layout over frames. A tracking-lost marker means the process's
exit is unknown, not that it kept running.

## Jev verdicts

When a session with no parent becomes `idle` after a turn that finished
normally (status `done`, not `error` or `interrupted`), Jev can audit whether
the work is finished, checking against the message you typed for that turn.
Audits need the **Decisions** role enabled in **Settings** > **Defaults**
and share its budget. The server skips child sessions, its helper
sessions for background summaries, and sessions whose Plan mode goal is
still `working` or `auditing`. See `tick_audits` in
[audits.rs](../../crates/ev-session/src/background/audits.rs).
[Plan mode](planning.md) explains goals and their audits.

A verdict appears under the turn as **Jev verified**, **Jev not done**,
**Jev uncertain**, **Jev is checking this turn**, or **Jev could not check**,
with a reason. **Why** expands the objective, probabilities, main gap, and
evidence. On the last turn, a verdict other than **Jev verified** offers
**Continue** while the session's Jev notification still offers it. This
sends Jev's reason as a new message; the turn is **Continued after Jev**.
A checking verdict never replaces a completed verdict. Notifications may offer
**Continue** and **Dismiss**. See [jev.rs](../../crates/ev-view/src/jev.rs).
