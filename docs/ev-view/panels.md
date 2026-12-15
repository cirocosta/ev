# Panels

The viewer has pages for machines, memory, settings and archives, as well
as Changes, Details and Timeline views for a session. Key bindings here are
defaults; [Commands](commands.md) lists and rebinds them.

**Archiving starts immediately and can remove clean managed workspaces.
Deleting an archived session permanently removes its history and
attachments.** Read [Archive a session](#archive-a-session) and
[Delete archived sessions](#delete-archived-sessions) first.

| Surface | Open it with |
| --- | --- |
| Machine page | Filter the sidebar to a machine, then choose **Machine page** |
| Project memory | Filter the sidebar to a project, then choose **Project page** |
| Settings | Cmd-, or **More** > **Settings…** |
| Notifications | The bell |
| Archives | The sidebar's **Archive** row or **More** > **Archives…** |
| Changes | Cmd-Shift-C or `/changes` |
| Details | Cmd-R |
| Timeline | `/timeline` |

A machine is an ev server that the viewer can reach. See
[Remote work](../remote.md).

## Machine page

The machine page shows the server build, host load, memory, disk and
session counts, recent charts, and machine memory. **Refresh** checks the
server again. If a poll fails, the last report remains with the error.

## Connect a machine

The viewer's Connect machine dialog is not implemented. See
[Remote work](../remote.md) for connecting servers.

## Projects

The project filter's **Project page** shows memory for the repositories
of that project's sessions. The viewer does not yet provide the project
management page.

## Memory

Memory is the set of short facts ev keeps so that later sessions start
with them. [Memory](../memory.md) explains the model. The viewer shows one
panel in three places, each with its own scope:

| Scope | Where | Contains |
| --- | --- | --- |
| Session | The Details view's **Memory** section | Facts the session recalled, added, updated, or forgot |
| Machine | The machine page | Facts of that server's machine |
| Project | A project's memory page | One memory section per repository of the project's sessions |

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

Open Settings with Cmd-, or **More** > **Settings…**. General holds
[Dictation](dictation.md) and SSH worker settings on this Mac; `EV_HOME`
moves the settings directory. The notification sound choice is saved, but
this viewer does not play notification sounds yet.

Providers and Defaults belong to the selected machine and apply to new
work. For a remote machine, connections and login are read-only; Defaults
remain editable. [Providers](../providers.md) describes the fields.
Shortcuts are covered in [Commands](commands.md).

Each tab saves its own changes. Reloading a tab with edits requires a
second confirmation; closing Settings with edits offers **Keep editing**
or **Discard and close**.

## Notifications

The bell opens unread server notifications, grouped under **Today** and
**Earlier**. The center shows the newest 50 and says when more remain.
Click a notification with a session to open it. Available action buttons act on
the server; if another client has control, the first click asks you to
confirm taking control and the second acts. Question notifications open
the session, where you can answer the question.

**Mark all read** requests that the servers mark the entries read. Entries
leave the center when the server reports them read. Esc closes the center.

## Archive a session

Start with `/archive` or **Archive** in the session's menu.

**Archiving starts at once, without confirmation. It stops active work,
closes the session and its unarchived subagent sessions, and can remove
their clean managed workspaces. Their history stays.** A directory you
chose and a session volume are left alone; see [Sessions](../sessions.md).

If uncommitted files or unpushed commits prevent cleanup, the workspace
stays and Archives reports that cleanup is incomplete. Inspect and keep
that work before choosing **Retry archive cleanup** in the session menu
or **Finish archive cleanup** in Archives. The archive review page and
its workspace discard flow are not available in this viewer. If another
client has control, the first attempt asks for confirmation; click again
to take control and archive.

## Archives

Open Archives from the sidebar's **Archive** row or **More** >
**Archives…**. Search filters records by title, summary, label, machine
or repository. Select a record to read its summary. **Full record** opens
the conversation; **Start from context** puts a reviewed summary into a
new-session draft. **Finish archive cleanup** retries pending cleanup.

**Execution timeline** and **Review this archive** report that they are
not built yet. On narrow windows, **Back to records** returns to the list.
Up and Down browse, Enter opens the full record, and Cmd-A selects the
visible results. Escape clears checked records before leaving Archives.

### Delete archived sessions

**Deleting removes a session's history and attachments from its server
for good, along with its library entry.**

Only an archived session can be deleted. In Archives, check records by
clicking their boxes, Cmd-clicking rows, or Shift-clicking a range.
**Select all** checks every record the search shows. Click **Delete**.

The dialog asks `Delete this archived session?` or `Delete N
sessions?` and says what goes: `Its history and attachments are removed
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

Archive review is not available in this viewer. The server limits an
archive summary and draft to 16 KiB each, and accepts up to 12 labels of
1 to 40 Unicode scalar values after trimming and lowercasing.

## Changes

Changes opens the checkout's live History. Open staged changes, unstaged
changes, or an individual commit in a diff tab. Click the repository name
to switch worktrees, or select **Pull Requests** to review open requests.

See [Repository Changes](../ev-desk/repository-changes.md) for the
checkout picker and diff navigation.

## Inspector

Cmd-R toggles the session's Details view. It shows session information and
sections including Goal, Plan, Instructions, Memory, Activity, Tools,
Files, Skills and Linked sessions. You can set a goal here, and pause,
resume, edit or clear it. The goal objective is shown as plain text.

Click the working directory to copy its full path when it is available.
A pod session shows its pod workspace.

## Timeline

Use **Chart** to see when operations ran. Drag to focus a time range,
or double-click a span to zoom to it. **Back** and **Reset** undo zoom.
Select a span to see its kind, duration, and start and end relative to
the beginning of the chart. An open span shows `live` instead of an end.
**Show in transcript** jumps to the source row when one is available.
The **Processes** lane includes shell processes not already represented
by calls that waited for them. **Subagent details** expands child work.

Use **Breakdown** to see what accounted for time in the whole session or
the selected Chart range. Select a ranked turn to see its activity groups;
select a group or wrapper operation to see the calls within it. Identical
prompts still have separate turn rows. **Refresh time** resamples open work.

- **Activity time** sums top-level timed steps, including queue and approval
  waits. Concurrent steps add. Nested calls explain their parent rather than
  being added again to a turn's activity time.
- **Covered** time counts each moment in the selected turn window once.
  **Unattributed** time is the rest of that window; it does not imply idleness.
  For example, two five-second calls overlapping by three seconds contribute
  ten seconds of activity and seven seconds of coverage.
- Some older records lack measured start or end times. Timeline can infer
  step bounds from the surrounding events. It does not assign durations to
  messages, thinking text, workspace setup, or between-turn notes in the
  Breakdown. Detached process time is only visible in Chart.
