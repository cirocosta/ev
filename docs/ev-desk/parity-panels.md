# Parity: panels

The pages and panes besides the feed: machine page, connecting a
machine, projects, memory, Settings, notifications, archiving, archives,
deleting, archive review, Changes, the inspector and the timeline. The
other parts of the old panels area have their own pages:
[terminal](parity-terminal.md), [planning and forks](parity-planning.md),
and [canvas and dictation](parity-canvas.md). How to read the columns is
in [Parity](parity.md).

At this commit the inspector's Details and Files tabs and the
notification inbox are in the tree (`ev-live` follows each machine's
notifications and the window draws the bell and its panel). Every other
row is `Missing` except where noted: the machine page, connecting,
Settings, archives, Changes and the timeline have no screen.

## Machine page, connecting, projects

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Host rows show load, memory, disk and session counts with charts reaching back 2 minutes, and the server build | [Panels: Machine page](../ev-view/panels.md#machine-page) | Missing | None | None | Polled every 3 s in the old viewer |
| Configured providers list the connections and models, with `Configuration only · credentials and connectivity are not verified` | [Panels: Machine page](../ev-view/panels.md#machine-page) | Missing | None | None | |
| Activity shows one lane per session for the last hour: turns, tool calls, approvals | [Panels: Machine page](../ev-view/panels.md#machine-page) | Missing | None | None | |
| Projects show each working directory with branch, uncommitted changes and session count | [Panels: Machine page](../ev-view/panels.md#machine-page) | Missing | None | None | |
| Running commands are grouped by owning session; "Open session" jumps to it | [Panels: Machine page](../ev-view/panels.md#machine-page) | Missing | None | None | |
| The machine's memory facts show on the page | [Panels: Machine page](../ev-view/panels.md#machine-page) | Missing | None | None | |
| Sessions list most recently updated first, 25 per page, with Previous and Next | [Panels: Machine page](../ev-view/panels.md#machine-page) | Missing | None | None | |
| Refresh asks the server again; when a poll fails the last report stays with the error | [Panels: Machine page](../ev-view/panels.md#machine-page) | Missing | None | None | |
| Connect takes an SSH alias or `user@host`; "Find SSH hosts" lists local SSH config and contacts nothing (`No hosts are contacted until you connect`) | [Panels: Connect a machine](../ev-view/panels.md#connect-a-machine) | Missing | None | None | |
| Connect checks whether ev runs on the host and changes nothing remote | [Panels: Connect a machine](../ev-view/panels.md#connect-a-machine) | Missing | None | None | |
| "Install and start" copies the worker to `~/.local/share/ev/ssh/bin/` and starts it, after you confirm (`No sudo, downloads or credentials copied...`) | [Panels: Connect a machine](../ev-view/panels.md#connect-a-machine) | Missing | None | None | |
| "Start Ev" starts the installed server (`No installation or upgrade.`) | [Panels: Connect a machine](../ev-view/panels.md#connect-a-machine) | Missing | None | None | |
| Advanced exposes the connection name, an SSH config path and the remote socket path | [Panels: Connect a machine](../ev-view/panels.md#connect-a-machine) | Missing | None | None | |
| A successful connection is saved as an SSH worker; "SSH workers" lists it and "Remove worker" removes it | [Panels: Connect a machine](../ev-view/panels.md#connect-a-machine) | Missing | None | None | |
| A project is a name and optional description; the page says `Organize sessions. Repositories and folders are optional working-copy inputs...` | [Panels: Projects](../ev-view/panels.md#projects) | Missing | None | None | |
| The catalog is stored by each machine's server; with several machines you pick the machine first | [Panels: Projects](../ev-view/panels.md#projects) | Missing | None | None | |
| New project, Save (rename or describe) and Restore project | [Panels: Projects](../ev-view/panels.md#projects) | Missing | None | None | |
| Delete then Confirm delete removes the catalog entry only; sessions and files stay | [Panels: Projects](../ev-view/panels.md#projects) | Missing | None | None | |
| "Move to project..." moves only the conversation (`Working directories and files never move.`), only a top-level session, to a non-archived project on the session's machine | [Panels: Projects](../ev-view/panels.md#projects) | Missing | None | None | |
| "Archive selected project..." lists the project's conversations on every machine, and after "Confirm frozen scope" runs one archive review per conversation, then marks the project archived | [Panels: Projects](../ev-view/panels.md#projects) | Missing | None | None | Later joiners are not included |

## Memory and Settings

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| One memory panel shows in three scopes: the inspector (session), the machine page, a project page | [Panels: Memory](../ev-view/panels.md#memory) | Missing | None | None | |
| "Remember something" adds a fact of one or two sentences; a fact edits in place | [Panels: Memory](../ev-view/panels.md#memory) | Missing | None | None | |
| The X on a fact forgets it; a `Forgot` line offers Undo for 10 seconds; the fact is marked, not erased | [Panels: Memory](../ev-view/panels.md#memory) | Missing | None | None | |
| The arrow on a fact moves it with "Move to" and a scope | [Panels: Memory](../ev-view/panels.md#memory) | Missing | None | None | |
| Accept or Reject a consolidation suggestion (`Suggested: Move to <scope>`, `Suggested: Forget`) | [Panels: Memory](../ev-view/panels.md#memory) | Missing | None | None | |
| In a session's panel, Restore a fact forgotten since the session used it, or Undo a merge | [Panels: Memory](../ev-view/panels.md#memory) | Missing | None | None | |
| A panel draws 40 facts, then "Show N more" | [Panels: Memory](../ev-view/panels.md#memory) | Missing | None | None | |
| Settings has four tabs: General, Providers, Defaults, Shortcuts | [Panels: Settings](../ev-view/panels.md#settings) | Missing | None | None | `ev view settings` parses (see [launch](parity-launch.md)) |
| General holds notification sounds, Dictation and SSH workers, stored in `~/.ev/settings.json` (`EV_HOME` moves it) | [Panels: Settings](../ev-view/panels.md#settings) | Missing | None | None | The path is computed (`Paths::settings`) |
| Providers and Defaults belong to a machine; a save says `Saved. Applies to new work; running tasks keep their selection.` | [Panels: Settings](../ev-view/panels.md#settings) | Missing | None | None | |
| For a remote machine, connections and login are read-only; Defaults stay editable | [Panels: Settings](../ev-view/panels.md#settings) | Missing | None | None | |
| Each tab saves with Save; if the file changed on disk the save stops with `Settings changed on disk. Reload before saving` | [Panels: Settings](../ev-view/panels.md#settings) | Missing | None | None | |
| Reload discards that tab's unsaved edits and asks a second click | [Panels: Settings](../ev-view/panels.md#settings) | Missing | None | None | |
| Closing Settings with unsaved edits asks "Keep editing" or "Discard and close" | [Panels: Settings](../ev-view/panels.md#settings) | Missing | None | None | |
| On Providers, "Log out" changes the stored login at once; "Remove connection" takes effect on save | [Panels: Settings](../ev-view/panels.md#settings) | Missing | None | None | |

## Notifications

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The bell shows the count of unread notifications that are not quiet, `9+` past nine | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/inbox.rs`, `chrome/toolbar.rs`) | interaction: `ev-desk/tests/inbox.rs` `an_unread_notification_raises_the_count`, `the_count_reads_nine_and_caps_at_nine_plus`, `a_quiet_notification_does_not_count` | `81-inbox-bell-light` (the new viewer only) | The old bell shows 9 as `9` and 10 as `9+` (`unread.min(10)`), which the new one copies; the count is the server's read state, taken from `Hub::notifications` |
| A notification stays in the center behind the bell, newest first, grouped under Today and Earlier | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/chrome/inbox.rs`) | interaction: `ev-desk/tests/inbox.rs` `the_panel_groups_entries_under_today_and_earlier` | `82-inbox-open-light`, `83-inbox-open-dark` (the new viewer only) | Like the old center, only unread entries are listed (a read one leaves when the server says it is read). The panel lists the newest 50 and says how many more there are; the old one scrolls a virtual list |
| A click on a notification opens its session and marks it read | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/inbox.rs`) | interaction: `ev-desk/tests/inbox.rs` `opening_an_entry_opens_its_session_and_marks_it_read_on_the_wire` | None | The mark goes to the server (`Hub::read_notifications`); the entry leaves, and the count falls, when the server's stream says it is read, not before. The old viewer marked it at once. A `memory` notification with no session is only marked read: the memory page is not built |
| `Approval needed` has Approve and Deny | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/inbox.rs`) | interaction: `ev-desk/tests/inbox.rs` `an_action_runs_on_the_server_and_a_refusal_for_control_arms_it` | `82-inbox-open-light` | The old inbox sends the server's notification action call (`ev_client::Client::act`), not the session's decide command, so it does not share the feed row's decision state: the server resolves the notification's session itself. The new one sends the same call (`Hub::act_notification`), one request in flight per entry |
| `Goal paused` has Resume and Clear; `Turn failed` has Retry (asks the model to check what the turn left done and try again) | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/chrome/inbox.rs`) | interaction: `ev-desk/tests/inbox.rs` `an_action_runs_on_the_server_and_a_refusal_for_control_arms_it` | `82-inbox-open-light` | The buttons are the actions the server lists on the notification, so no kind needs a feature of the viewer, except `answer` |
| `Jev: not done` and `Jev: uncertain` have Continue and Dismiss; `Finished` has no buttons | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/chrome/inbox.rs`) | interaction: `ev-desk/tests/inbox.rs` `an_action_runs_on_the_server_and_a_refusal_for_control_arms_it` | `82-inbox-open-light` | As above: Continue and Dismiss are the server's actions; an action with `open` as its effect opens the session |
| `Question` shows the question's options | [Panels: Notifications](../ev-view/panels.md#notifications) | Missing | None | None | The question card (options, drafts, context) is not built; a question notification lists its title and place and a click opens the session, where the feed's question answers it |
| When another client controls the session the first click arms the button (`Another client has control; click again to take it`) | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/inbox.rs`) | interaction: `ev-desk/tests/inbox.rs` `an_action_runs_on_the_server_and_a_refusal_for_control_arms_it` | None | The refusal is `RequestError::NotController`; the second click sends the same action with `claim` |
| "Mark all read" clears the unread state on the servers; an empty center reads `All caught up` | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/inbox.rs`) | interaction: `ev-desk/tests/inbox.rs` `mark_all_read_sends_the_ids_and_the_count_falls_when_the_server_says`, `an_empty_inbox_reads_all_caught_up` | `84-inbox-empty-light` (the new viewer only) | One request per machine with the ids; the count falls when the server says so |
| A mark-read that fails leaves the entry unread and says why | [Panels: Notifications](../ev-view/panels.md#notifications) | Implemented (`ev-desk/src/inbox.rs`) | interaction: `ev-desk/tests/inbox.rs` `a_failed_mark_read_leaves_the_entry_unread_and_says_why` | None | The reason shows on the entry's card (`Could not mark read: ...`); the old viewer marked it at once and showed one notice for the last failure |
| A notification also shows as a toast | [Panels: Notifications](../ev-view/panels.md#notifications) | Missing | None | None | Not built |
| The viewer adds its own entries for the outcome of an operation, such as a deletion | [Panels: Notifications](../ev-view/panels.md#notifications) | Missing | None | None | Not built; the old entries are never persisted |
| Each kind has its own icon and color | [Panels: Notifications](../ev-view/panels.md#notifications) | Missing | None | None | The new cards have a blue dot for unread; icons cannot paint inside a floating panel yet |
| A notification of the session the reader is looking at is read at once | [Panels: Notifications](../ev-view/panels.md#notifications) | Missing | None | None | Not built |
| Notification sounds play, and `EV_VIEW_SOUNDS=0` turns them off | [Panels: Notifications](../ev-view/panels.md#notifications) | Missing | unit: `ev-desk/src/paths.rs` `theme_sounds_and_dictation` | None | Only the variable is parsed |

## Archiving, archives, deleting, review

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Archive starts from `/archive`, a session's menu, the hover icon in the sidebar, or a drag onto the sidebar's Archive row | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| Archiving starts at once with no confirmation and no undo | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | Keep this rule; it is a data-removing action |
| It stops active work in the session and its unarchived subagents, closes them (subagents first), and removes each managed workspace; the history stays | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| A clean or absent workspace is removed and the tab closes | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| Uncommitted files or unpushed commits keep the workspace: `Workspace kept: uncommitted files or unpushed commits prevent cleanup.`; the review opens and "Inspect workspace" opens its files | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| "Retry archive cleanup" (menu) or "Finish archive cleanup" (Archives) retries after you commit and push | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| "Discard changes…" asks `Discard uncommitted files and unpushed commits permanently for MACHINE / SESSION? This cannot be undone.`; "Keep changes" goes back | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| "Discard permanently" removes that workspace and responds to a mouse click only, not the keyboard; each other workspace asks again | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| "Back to chat" leaves the session closed, the workspace in place, cleanup pending | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| `Another client has control. Click the archive button again to take control and archive.` | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| The session's auto-generated summary is stored as the archive's summary; a session without a managed workspace loses no files | [Panels: Archive a session](../ev-view/panels.md#archive-a-session) | Missing | None | None | |
| Archives is a library, `A place for work worth revisiting`; "Search records" filters by title, summary, label, machine or repository | [Panels: Archives](../ev-view/panels.md#archives) | Missing | None | None | |
| A row reads Reviewed, Not reviewed or Cleanup pending, with the last updated date | [Panels: Archives](../ev-view/panels.md#archives) | Missing | None | None | |
| A record offers "Approved summary" (default), "Full record" (read-only conversation) and "Execution timeline" | [Panels: Archives](../ev-view/panels.md#archives) | Missing | None | None | |
| "Start from context" opens the new-session page with a block citing the summary; "Review this archive" and "Finish archive cleanup" appear by state | [Panels: Archives](../ev-view/panels.md#archives) | Missing | None | None | |
| "Record details" shows the source identifier, repository and retention; cleanup and offline notices stay visible; "Back to app" keeps the sidebar layout | [Panels: Archives](../ev-view/panels.md#archives) | Missing | None | None | |
| Archives keys: Up and Down browse, Enter opens the full record, Tab reaches actions, Cmd-A selects the visible results, Esc clears checked records before leaving | [Panels: Archives](../ev-view/panels.md#archives) | Missing | None | None | |
| A record shows `Workspace removed · Full session record retained`; an offline machine's record stays listed but its full record needs a connection | [Panels: Archives](../ev-view/panels.md#archives) | Missing | None | None | |
| Delete works from Archives (checkbox, Cmd-click, Shift-click range, "Select all"), the sidebar trash icon on an archived session, or the menu's "Delete..." | [Panels: Delete archived sessions](../ev-view/panels.md#delete-archived-sessions) | Missing | None | None | |
| The dialog says `Delete this archived session?` or `Delete N sessions?`, `Its history and attachments are removed for good.`, `Includes N subagents.`, `Workspace files are not removed.` | [Panels: Delete archived sessions](../ev-view/panels.md#delete-archived-sessions) | Missing | None | None | |
| "Delete permanently" deletes; Cancel, Esc or a click outside leaves everything; unsaved file drafts add a warning | [Panels: Delete archived sessions](../ev-view/panels.md#delete-archived-sessions) | Missing | None | None | |
| Deleting a session deletes its archived subagent sessions | [Panels: Delete archived sessions](../ev-view/panels.md#delete-archived-sessions) | Missing | None | None | |
| Refusals: `Archive the parent session before deleting its subagent` | [Panels: Delete archived sessions](../ev-view/panels.md#delete-archived-sessions) | Missing | None | None | |
| Refusals: `Active subagent history cannot be deleted; archive it separately first` | [Panels: Delete archived sessions](../ev-view/panels.md#delete-archived-sessions) | Missing | None | None | |
| Refusals: `Refresh all machines before deleting; a peer is offline` | [Panels: Delete archived sessions](../ev-view/panels.md#delete-archived-sessions) | Missing | None | None | |
| Refusals: `Its journal is damaged; repair or remove the file on the server` | [Panels: Delete archived sessions](../ev-view/panels.md#delete-archived-sessions) | Missing | None | None | |
| Archive review opens when an archive cannot finish, from Archives, or when archiving a project | [Panels: Archive review](../ev-view/panels.md#archive-review) | Missing | None | None | |
| You may write a summary of at most 16 KiB and up to 12 labels of at most 40 characters each | [Panels: Archive review](../ev-view/panels.md#archive-review) | Missing | None | None | |
| "Refresh draft" asks for a new suggestion and keeps text you edited; "Archive session" stores the summary and labels and archives | [Panels: Archive review](../ev-view/panels.md#archive-review) | Missing | None | None | |
| Details lists each workspace as `Removed:` or `Changes remain:` with the error; "Full record" and "Timeline" open the session | [Panels: Archive review](../ev-view/panels.md#archive-review) | Missing | None | None | |

## Changes, inspector, timeline

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Changes lists the files the session and its subagents changed, grouped by machine and directory, with size of change and author | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | The row model has per-call diffs only |
| It opens as its own tab from the bar's `+N,-N` button, Cmd-Shift-C or `/changes`, or focuses the open one | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| "Net" shows the file's net diff computed by the session's server; "Steps" shows each edit in order | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| "Show in transcript" jumps to the tool call and leaves the Changes tab open | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| "Edit" opens the file in the editor | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| A diff preview shows its first 10 lines, then "Show N more lines" | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| In the tab, `j` and `k` or the arrows pick a file, Enter switches Net and Steps, Esc returns to the conversation's tab | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| The tab keeps the picked file while open; the file list's width lasts while the session is open | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| "Add comment" or "Suggest edit" on a diff line or range writes the comment in the message box and the line shows `Commenting in composer` | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| The conversation takes the keys; if it shared a column with Changes it moves to a column of its own on the left | [Panels: Changes](../ev-view/panels.md#changes) | Missing | None | None | |
| The inspector shows Summary, Goal, Plan, Instructions, Memory, Activity, Tools, Files, Skills, Linked sessions | [Panels: Inspector](../ev-view/panels.md#inspector) | In progress (`ev-desk/src/chrome/details.rs`, `chrome/sections.rs`) | interaction: `tests/details.rs` `a_section_header_folds_and_opens_its_body`, `the_facts_say_where_the_session_stands`; unit: `chrome/details.rs` `the_text_is_built_once_for_the_same_snapshot` | poses `64-details-idle-light`, `66-details-running-light`, `67-details-closed-light`, `70-details-open-light` | Built with the old folds (Linked sessions, Tools, Files, Skills start closed): the facts block, Goal, Summary, Plan, Instructions, Memory (what the session used, and Remember something), Activity, Linked sessions, Tools, Files touched, Skills. Not built: the Timeline, a tool's list of calls, a linked session's title (the id shows), tooltips |
| "Set a goal" starts a goal from the inspector; an explicit goal shows state, budget, full Markdown objective and Pause or Resume, Edit, Clear | [Panels: Inspector](../ev-view/panels.md#inspector) | In progress (`chrome/sections.rs` `goal`) | interaction: `tests/details.rs` `set_a_goal_opens_the_description_editor`; unit: `chrome/sections.rs` `a_goal_stands_by_its_status_and_the_turn` | poses `68-details-goal-light`, `69-details-goal-dark` | Pause, Resume, Clear send `GoalCommand`. Edit is an in-place editor that sends `GoalCommand::Edit`, not `/goal edit` in the composer, which has no slash commands. The objective is plain text, not Markdown. See [planning](parity-planning.md) |
| A field you edited by hand is marked "Edited" with "Reset to auto" | [Panels: Inspector](../ev-view/panels.md#inspector) | In progress (`chrome/details.rs` `origin`, `details_ops.rs`) | interaction: `tests/details.rs` `editing_the_title_sends_it_and_escape_cancels` | pose `64-details-idle-light` | Title and description edit in place and send `SetMeta`; Reset to auto sends an empty text and has no test of its own. The AI refresh control on the Summary and Plan headers calls `Hub::refresh_label`, untested |
| "Inspect loaded context and prompt" opens the context the session loaded | [Panels: Inspector](../ev-view/panels.md#inspector) | In progress (`details_ops.rs` `open_instructions`) | None | pose `70-details-open-light` | Opens the Prompt page on the first turn's prompt; no test of the click |
| The working directory copies its full absolute path on click; hover shows the path and machine; a pod session shows the pod workspace; an unavailable directory is a dimmed row that cannot be copied | [Panels: Inspector](../ev-view/panels.md#inspector) | In progress (`chrome/details.rs` `workspace`) | unit: `chrome/details.rs` `home_is_written_as_a_tilde_at_a_directory_boundary` | pose `64-details-idle-light` | The click copies the path, the pod workspace wins, an unavailable directory is dimmed and inert. The directory comes from the listing, since the snapshot lacks it. No hover tooltip (the toolkit has none) |
| Cmd-R shows or hides the inspector | [Workspace: Sidebar and inspector widths](../ev-view/workspace.md#sidebar-and-inspector-widths) | Missing | None | None | The `inspector_open` record exists |
| The Files tab lists the workspace as a lazy tree with git badges; a folder loads when opened; Refresh reloads | [Panels: Inspector](../ev-view/panels.md#inspector) | In progress (`ev-desk/src/chrome/files.rs`, `files_ops.rs`) | unit: `chrome/files.rs` `folders_load_when_opened_and_nest_their_rows`, `a_failed_folder_says_why_and_a_click_retries`, `a_deferred_status_decorates_the_names` | poses `72-files-tab-light`, `73-files-tab-dark` | A click on a file opens nothing and says so: no file editor. Not built: the context menu, the keys, read-count colors and tooltips |
| The timeline has Chart (operations over time, a Processes lane for shell commands) and Graph (`Aggregate call time; parallel work adds`) | [Panels: Timeline](../ev-view/panels.md#timeline) | Missing | None | None | |
| In the chart, a drag focuses a time slice and a double-click on a span zooms; Back and Reset undo the zoom | [Panels: Timeline](../ev-view/panels.md#timeline) | Missing | None | None | |
| Selecting an operation offers Zoom and "Show in transcript"; "Subagent details: on" or "off" includes or hides subagent operations | [Panels: Timeline](../ev-view/panels.md#timeline) | Missing | None | None | |
