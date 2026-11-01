# Secondary surfaces

Besides the session feed and composer, the viewer has pages, panes, and
overlays for machines, projects, memory, settings, notifications, archives,
review, and timing. This page gives one section per surface: what it
shows, how you reach it, and the behavior that is easy to miss. Source paths
are under [crates/ev-view/src](../../crates/ev-view/src).

Most of these have no default keyboard shortcut. The ones that do are
`cmd-,` (settings), `cmd-r` (inspector), `cmd-shift-c` (changes), and
`cmd-e` (files), from the `CATALOG` in
[shortcuts/model.rs](../../crates/ev-view/src/shortcuts/model.rs). Slash
commands such as `/changes` and `/archive` come from
[commands.rs](../../crates/ev-view/src/commands.rs). See
[commands](commands.md) for the full list and [workspace](workspace.md) for
where pages and panes sit in the window.

| Surface | Kind | Reached from |
|---|---|---|
| Machine page | page | sidebar More menu, palette |
| Connect a machine | modal | sidebar More menu |
| Projects | page | sidebar More > Manage projects |
| Memory | panel and page | inspector, machine page, notification |
| Settings | page or window | `cmd-,`, app menu, `ev-view settings` |
| Notifications | bell, center, toasts | top bar bell |
| Archive library | page | sidebar "Archive" row |
| Archive review | page | library review, archive blocker, project archive |
| Changes | pane | `cmd-shift-c`, `/changes`, session bar |
| Review comments | inline cards | hover button on an anchor |
| Inspector | right pane | `cmd-r`, View menu |
| Timeline | panel | session bar "Timeline", `/timeline` |
| Jev verdicts | line under a turn | automatic |

## Machine page

[machine.rs](../../crates/ev-view/src/machine.rs) is the page of one
machine. From top to bottom it shows the server build ("Server build ..."),
a "Refresh" button, load, memory, disk, and session rows with short
sparklines, the configured providers, provider call metrics, activity, the
projects table, running commands, a machine-scoped memory panel, and the
machine's sessions grouped by project, 25 per page.

You open it from the sidebar More menu, a palette item, or history; all of these end in `Root::show_machine`.

- Only an open machine page polls health. `feed::health` asks every 3 s
  (`HEALTH_EVERY` in [feed.rs](../../crates/ev-view/src/feed.rs)), because
  the activity report can reach hundreds of kilobytes.
- A failed poll keeps the last good data and marks it stale or
  disconnected instead of blanking the page.
- "Configured providers" shows configuration only; the page states that
  credentials and connectivity are not verified.
- Provider call metrics
  ([machine/provider_metrics.rs](../../crates/ev-view/src/machine/provider_metrics.rs))
  come from the server, with "15m" and "1h" windows and p50, p95, and p99
  columns. They count native calls only; the page notes that an external
  Claude Code runtime is not measured.

The projects table ([projects.rs](../../crates/ev-view/src/projects.rs))
lists each directory the machine's sessions work in, with branch, ahead and
behind counts, changes, and session counts. It is read-only.

"Running commands" ([processes.rs](../../crates/ev-view/src/processes.rs))
lists live shell work grouped by owning session, with elapsed time and,
when expanded, PID, memory, CPU time, and a command preview. It never
signals or stops a process; its only actions open the owning session.

## Connect a machine

[connect_machine.rs](../../crates/ev-view/src/connect_machine.rs) is the
"Connect a machine" flow for SSH hosts. It takes an SSH alias or
`user@host`, with optional connection name, SSH config path, and remote
socket under "Advanced". Host suggestions come from your local SSH config,
and the page says "No hosts are contacted until you connect."

You open it from **More > Connect machine** in the sidebar, or the connection
controls on the new directory session page. It shows as a modal overlay; clicking the backdrop or pressing
Escape closes it.

- Connect first checks the remote without changing it. Installing or
  starting ev needs its own confirmation ("Install and start" or "Start
  Ev"); Enter never authorizes that step.
- A lost reply to a setup request is not retried as a new mutation. The
  viewer polls the operation every 500 ms for up to 240 s.
- A worker is saved to settings only after the connection verifies
  (`add_worker` in [store.rs](../../crates/ev-view/src/settings/store.rs)).

## Projects

[work_project_manager.rs](../../crates/ev-view/src/work_project_manager.rs)
is the "Projects" page: an organizational catalog of named projects with an
optional description, independent of repositories. You reach it from the
sidebar's **More > Manage projects** action.

- Delete takes two clicks ("Delete", then "Confirm delete").
- Saves are conditional writes followed by a re-list. On failure your draft
  is kept; a concurrent change is reported rather than overwritten.
- Quitting with an unsaved project draft opens this page and warns
  before quitting ("Cancel" or "Quit Anyway"), so a draft is not lost
  silently; it does not force you to save.

## Memory

[memory.rs](../../crates/ev-view/src/memory.rs) shows and edits the facts ev
keeps for a session, a machine, and a project. One panel type serves three
places:

- the "Memory" section of the session inspector,
- the "Memory" section of the machine page,
- a project memory page ("Facts every session in ... starts with, on every
  machine."), opened from a memory notification. Project-scoped facts are also
  available in the session inspector.

You can add ("Remember something"), move, and forget facts, and accept or
reject suggested ones. `ev-view memory-demo` opens a synthetic panel that
reads no server ([memory/demo.rs](../../crates/ev-view/src/memory/demo.rs)).

- It lists once, then follows a store watch and lists again only when a
  change concerns it, debounced by 120 ms.
- It draws at most 40 facts before "Show ... more".
- "Undo" after forgetting a fact is offered for 10 s.

## Settings

[settings.rs](../../crates/ev-view/src/settings.rs) has the tabs "General",
"Providers", "Defaults", and "Shortcuts". General holds notification sounds
and SSH workers
([settings/workers.rs](../../crates/ev-view/src/settings/workers.rs));
Providers and Defaults share one view
([settings/providers.rs](../../crates/ev-view/src/settings/providers.rs))
for provider connections and the model roles "Work", "Background",
"Decisions", "Realtime", and "Dictation".

Open it with `cmd-,` or the app menu's "Settings..." (both the
`OpenSettings` action). With a main window open it replaces the main pane
and keeps your place; otherwise it opens a standalone "Settings" window.
`ev-view settings` opens only that window, without the machine feed.

- Local settings live in `$EV_HOME/settings.json` (or `~/.ev/settings.json`).
  A save rewrites only changed keys, writes a `0600` temporary file and
  renames it, and refuses if the file changed on disk since it was read.
- Closing or quitting with unsaved edits asks you to keep editing or
  discard. "Reload" with edits is a two-click confirm: the first click only
  warns that it discards your edits.
- Provider connections and login are editable only on the local machine;
  for remote machines they are read-only.

## Notifications

[notify.rs](../../crates/ev-view/src/notify.rs) keeps an inbox that follows
each machine's notifications plus local feedback from this window. Three
views draw it, each its own entity so a new notification redraws only them,
not the sidebar or the transcript:

- Toasts ([notify/toasts.rs](../../crates/ev-view/src/notify/toasts.rs)),
  at most 3 at a time, lasting 6 s, or 2.2 s after you answer. A toast that
  waits for an answer stays; hovering or a background window postpones
  expiry.
- The bell in the top bar
  ([notify/center.rs](../../crates/ev-view/src/notify/center.rs)) with an
  unread count up to "9+".
- The notification center (`Center`, in the same file), which the bell
  opens: a panel with "Today" and "Earlier" groups, "Mark all read", and
  "All caught up" when empty.

Toasts and the center share question cards
([notify/question.rs](../../crates/ev-view/src/notify/question.rs)), so you
can answer a session's question without opening it.

A notification raises a toast only when it is news. If you are already
looking at that session, it is marked read without a toast. An action that
would take control from another client needs a second click.

## Archive library

[archives.rs](../../crates/ev-view/src/archives.rs) is a searchable library
of archived or reviewed session records, independent of their workspaces.
Each record shows its summary and offers "Full record", "Execution
timeline", "Start from context", and a review button. Reach it from the
sidebar's "Archive" row, or by clicking an archived session.

- Search matches every word, case-insensitively, against title, summary,
  labels, machine, and repository.
- "Start from context" starts a new session with the record as reference
  material and a reminder that the old workspace may be gone.
- Delete only asks the root, which confirms first.

## Archive review

The archive icon, `/archive`, and dropping on "Archive" submit directly.
Confirmed archives close their tabs; the most recently used surviving tab
replaces an archived selection, or the session list if no tabs remain.
Other views stay put. Cleanup checks still protect managed workspaces.

[archive_review.rs](../../crates/ev-view/src/archive_review.rs) offers summary,
labels, and details for blockers or explicit library review. Project archive
confirmations remain separate. Archiving preserves history and stops descendants.

- Dirty workspaces require explicit consent to discard uncommitted files and
  unpushed commits ("Discard permanently"), accepted only by a plain mouse click.
- A refreshed suggestion never overwrites a summary you edited.
- When approval is uncertain, the exact summary and labels are kept so a
  retry sends the same thing. Network work happens in the root, not here.

## Changes and diffs

[changes.rs](../../crates/ev-view/src/changes.rs) is the session's
changeset: every file it and its subagents changed, grouped by machine and
directory, with sizes and authors. "Net" shows each file's net diff and
"Steps" each edit in order with "Show in transcript". Toggle it with
`cmd-shift-c` (`ToggleChanges`), `/changes`, or the session bar; Escape
closes it. The pane's UI is
[session/changing.rs](../../crates/ev-view/src/session/changing.rs). Net
diffs come from the server of the session that made the change
(`client.changes`), asked for when the pane opens.

[diff.rs](../../crates/ev-view/src/diff.rs) draws diffs both here and in
tool results: hunk headers, old and new line numbers, and changed words
within a line. Each diff line is a transcript row, so a frame draws only
the lines in view; previews show 10 lines before "Show N more lines". For
older logs that only carry old and new text, it rebuilds the diff with an
LCS capped at 250,000 cells and otherwise shows removals then additions.
[diff/code_line.rs](../../crates/ev-view/src/diff/code_line.rs) paints a
code line as one element.

## Review comments

[review.rs](../../crates/ev-view/src/review.rs) and
[comments.rs](../../crates/ev-view/src/comments.rs) let you comment on a
diff line or range, an answer block, a prompt, a tool call, a test, a plan
step, or a question. Its hover button opens blue comment mode in the main composer,
with target, Add comment, and Cancel; only a marker stays at the source. Message
drafts and configured keys are preserved. "Suggest edit" adds a diff-line suggestion.
In Changes, the same box appears below the diff without closing Changes.

- Anchors are locators every viewer agrees on, such as `diff:CALL:3-5`.
- Drafts are saved to `$EV_STATE/view-reviews/` per machine and session,
  and the file is deleted when no drafts remain.
- Sending a message attaches local drafts as one review, using the message
  as its summary. The server records the comments for every viewer.

## Inspector

[inspector.rs](../../crates/ev-view/src/inspector.rs) is the right pane of a
session, with "Files" and "Details" tabs. Details shows the session's
facts inline (permissions, start time, identity, usage), then foldable
sections: "Goal", "Summary", the milestone "Timeline", "Plan",
"Instructions", "Memory", "Activity", "Linked sessions", "Tools", "Files",
and "Skills". Toggle it with `cmd-r` or View > "Toggle Inspector".

- The last four sections start folded (`FOLDED`) and build no rows folded.
- Open state and width persist in `$EV_STATE/view-layout.json` ([layout.rs](../../crates/ev-view/src/layout.rs)).
- Milestones ([inspector/milestones.rs](../../crates/ev-view/src/inspector/milestones.rs))
  are labeled as AI-generated and update with the summary.

The "Skills" section comes from [skills.rs](../../crates/ev-view/src/skills.rs):
the skill catalog the server recorded when the session started, split into
project and global skills. It never reads the disk. Clicking a row copies
the skill's path.

## Timeline

[flame.rs](../../crates/ev-view/src/flame.rs) turns a session into spans: a
flame chart laid out in time (turn over step over subagent steps) and a
flame graph that sums the same time by what ran. The timeline panel shows
them as "Chart" and "Graph", with a "Processes" lane from
[flame/processes.rs](../../crates/ev-view/src/flame/processes.rs). Open it
with the session bar's "Timeline" button, `/timeline`, or the archive
pages' timeline buttons. The panel is
[session/strip.rs](../../crates/ev-view/src/session/strip.rs);
[timeline.rs](../../crates/ev-view/src/timeline.rs) paints and navigates
time over the transcript.

- Gaps over 60 s between turns fold into narrow breaks, so one long pause
  does not squash the work. All breaks together take at most 30% of the
  busy time (`BREAKS_SHARE`), about 23% of the axis, and one break at most
  6% (`BREAK_SHARE`).
- The model is built only while the panel shows, and its layout is spread
  over frames.
- Process lanes are evidence separate from call timing; a lost tracking
  signal is drawn as a marker, not as proof that a process kept running.

## Jev verdicts

Jev is ev's independent completion auditor. When a top-level session goes
idle after a turn that ended `done`, the server's background audit
(`tick_audits` in
[audits.rs](../../crates/ev-session/src/background/audits.rs)) asks a
model whether the work is really finished. It runs only while the
server's `decisions` policy is enabled, and within a shared audit budget.
`/goal` uses the same verdicts: it keeps working "until Jev verifies it".

[jev.rs](../../crates/ev-view/src/jev.rs) draws the verdict under the
turn's end: "Jev verified", "Jev not done", "Jev uncertain", "Jev is
checking this turn", or "Jev could not check", with a short reason. "Why"
expands what Jev was asked, how likely each outcome looked, the main gap,
and what it read. When a verdict is not verified, the last turn offers
"Continue", which runs the matching notification's continue action.

- A "checking" verdict never replaces a verdict Jev already gave. The
  verdict also arrives as a notification with "Continue" and "Dismiss".
