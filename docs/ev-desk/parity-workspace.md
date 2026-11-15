# Parity: workspace

The main window: sidebar, tabs, columns, projects, machines, opening and
creating sessions, and what the viewer remembers. How to read the
columns is in [Parity](parity.md). Paths are relative to `crates/`.

What exists: the session directory in `ev-live` (all sessions of all
machines, sorted, nested, with machine state), the surface (virtual list)
in `ev-ui`, and the records in `ev-desk/src/record/`, which read and
write the old viewer's files. The window, sidebar and tabs are on a
branch that is not merged, so those rows are `In progress` and have no
test. The directory carries no project, no unread mark and no archive
filter.

## Sidebar

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The window has a sidebar, columns with tab strips, and an inspector | [Overview: Tour of the window](../ev-view/README.md#tour-of-the-window) | In progress | None | None | |
| The sidebar lists the sessions of every reachable machine in one feed | [Workspace: Sidebar](../ev-view/workspace.md#sidebar) | In progress | data: `ev-live/tests/client.rs` `the_directory_lists_machines_and_costs_nothing_while_nothing_changes` | None | The directory is built; no sidebar draws it |
| The header has a New button, a search box, a machine filter, a project filter and a More menu | [Workspace: Sidebar](../ev-view/workspace.md#sidebar) | In progress | None | None | |
| Cmd-B shows or hides the sidebar | [Workspace: Sidebar](../ev-view/workspace.md#sidebar) | In progress | None | None | The binding and the `sidebar_open` record exist |
| Rows sort by approval or question, then running, then recency | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | Model only (`ev-live/src/directory.rs`) | data: `ev-live/src/directory/tests.rs` `orders_by_attention_then_running_then_recency_and_nests_children` | None | |
| The third group, an unread finished turn or a failed last turn, sorts above idle sessions | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | Missing | unit: `ev-desk/src/record/seen.rs` `unread_follows_since_and_the_last_sight` | None | Model gap: the directory sorts by attention, running and recency only, so an unread session is not above an idle one; the row shows the New result mark (`sidebar/model.rs` `Mark`) |
| The order holds still while the pointer is over the sidebar or it has focus | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | Implemented (`ev-desk/src/app.rs` `sync`, `page.rs` `sidebar_column`) | unit: `ev-desk/tests/sidebar.rs` `the_order_holds_still_while_the_pointer_is_over_the_sidebar` | None | While held the sidebar keeps the directory it showed and takes the newest when the pointer or the keyboard leaves; the old viewer also refreshed the content of held rows in place, which needs a lookup of a session by key in the directory |
| A row shows the title and age, then the project and machine | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | In progress | None | None | `Summary` has no project |
| Status words: Approval, Question, Working | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | Implemented (`ev-desk/src/sidebar/paint.rs` `mark_word`) | unit: `ev-desk/tests/sidebar.rs` `a_finished_turn_is_a_new_result_until_the_reader_opens_the_session`; data: `directory/tests.rs` (same test) | None | An idle session that is seen has no word |
| Status word "New result" with a heavier title when a turn finished since you looked | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | Implemented (`ev-desk/src/sidebar/paint.rs`, `sidebar/seen.rs`, `persist.rs` `see`) | unit: `ev-desk/tests/sidebar.rs` `a_finished_turn_is_a_new_result_until_the_reader_opens_the_session`, `a_subagents_result_is_never_new`; `persist.rs` `what_the_reader_saw_is_kept_in_view_seen_json_and_comes_back` | None | Model gap: `Summary` has no `ended`, so an idle session's update time stands for the end of its last turn; the record is `view-seen.json`, and the session on screen counts as seen |
| Status word "Failed" when the last turn failed | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | Missing | None | None | Model gap: `Summary` carries no `ended` (time and status), so a failed last turn is not known to the sidebar |
| Status word "Offline" and a dimmed row when the machine cannot be listed | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | Implemented (`ev-desk/src/sidebar/model.rs` `Mark::Offline`, `paint.rs`) | unit: `ev-desk/tests/sidebar.rs` `a_machine_that_cannot_be_listed_marks_its_rows_offline` | None | The menu entry that ends in `offline` needs the machine filter |
| A parent row shows the most pressing mark of the rows it hides | [Workspace: Order and marks](../ev-view/workspace.md#order-and-marks) | Missing | None | None | Needs the hidden children of the next row: see the row for `View more` |
| Subagents nest under the session that delegated them | [Workspace: Subagents and archived sessions](../ev-view/workspace.md#subagents-and-archived-sessions) | Model only (`directory.rs`) | data: `directory/tests.rs` (same test) | None | A parent cycle is broken at its smallest key |
| A branch shows its first three rows; "View more (N)" expands the rest | [Workspace: Subagents and archived sessions](../ev-view/workspace.md#subagents-and-archived-sessions) | Missing | None | None | Model gap: the directory publishes every session in one flat list, so a branch's hidden rows (and the parent's mark of them) need a pass over the sessions on each snapshot, which the UI thread must not make; `ev-live` should publish a collapsed view or each parent's child count |
| A fork is an independent top-level row | [Workspace: Subagents and archived sessions](../ev-view/workspace.md#subagents-and-archived-sessions) | Model only (no parent) | None | None | |
| Subagents file under their outermost listed parent's project, across machines, and follow its moves | [Workspace: Subagents and archived sessions](../ev-view/workspace.md#subagents-and-archived-sessions) | Missing | None | None | |
| Closed sessions leave the sidebar; More > Archives... browses them; More has Settings... | [Workspace: Subagents and archived sessions](../ev-view/workspace.md#subagents-and-archived-sessions) | Missing | None | None | The directory keeps a `Closed` status |
| The search box keeps sessions where every word is in the title, machine name or project name | [Workspace: Filters and search](../ev-view/workspace.md#filters-and-search) | Missing | None | None | |
| The machine and project menus narrow the feed to one; a search or project filter expands matching branches | [Workspace: Filters and search](../ev-view/workspace.md#filters-and-search) | Missing | None | None | |
| Opening a session the filters hide clears only the filters that hide it | [Workspace: Filters and search](../ev-view/workspace.md#filters-and-search) | Missing | None | None | |
| Search text and filters are not saved; each launch shows all machines and projects | [Workspace: Filters and search](../ev-view/workspace.md#filters-and-search) | In progress | None | None | No record holds them, as required |
| Empty states: `Looking for ev servers`, `No sessions yet`, `No matching sessions` | [Workspace: Filters and search](../ev-view/workspace.md#filters-and-search) | Missing | None | None | |
| A machine that cannot be listed adds a row with its name and the error; its menu entry ends in `offline` | [Workspace: Filters and search](../ev-view/workspace.md#filters-and-search) | Missing | None | None | The directory holds the reason (`MachineStatus`) |
| A click on a row opens the session | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | In progress | toolkit: `ev-ui/tests/surface_view.rs` `a_click_reports_the_row_the_hit_and_the_local_point` | None | |
| With the sidebar focused Up and Down move, Enter opens, Esc returns focus to the window | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Implemented (`ev-desk/src/page.rs` `sidebar_keys`, `feed_ops.rs` `sidebar_keys`) | unit: `ev-desk/tests/sidebar.rs` `up_and_down_move_enter_opens_and_escape_returns_the_keyboard` | None | Esc gives the keyboard to the feed |
| Resting the pointer on a row shows a hover card with approve, deny and answer buttons | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | None | None | |
| The context menu has Open, Rename, Copy Session ID, and Copy Session Directory (dimmed if unavailable) | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | None | None | |
| The menu has Approve and Deny when an approval waits, and Answer "..." for one single-choice question | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | None | None | |
| The menu has Stop when a turn is active, and Mark as Read or Unread for a non-subagent with an unread or finished turn | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | unit: `record/seen.rs` `forget_makes_the_last_turn_unread_again` | None | The record exists; the menu does not |
| The menu has Archive, and "Retry archive cleanup" for a closed session with unfinished cleanup | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | None | None | |
| The menu has "Move to project...", Open Beside or Move Tab Beside, Merge Pane (Keep Tabs), Swap Panes, Next Needing You | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | None | None | |
| Delete... appears for a closed session and removes it for good after a confirmation | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | None | None | |
| An action that takes control from another client first reads `click again to take control` | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | None | None | |
| Copying an ID or directory does not take control; an unlisted restored tab can only copy the ID | [Workspace: Rows, cards, and the context menu](../ev-view/workspace.md#rows-cards-and-the-context-menu) | Missing | None | None | |

## Projects, machines, creating sessions

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A project is a name and description; unassigned sessions show under "Unassigned" in the project filter | [Workspace: Projects](../ev-view/workspace.md#projects) | Missing | None | None | |
| More > Manage projects... opens the catalog; "Move to project..." moves a session; "Archive selected project..." shows while one project is filtered | [Workspace: Projects](../ev-view/workspace.md#projects) | Missing | None | None | |
| The last machine chosen for each project is remembered | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented (`ev-desk/src/record/small.rs`) | unit: `small.rs` `placement_reads_the_old_file_and_keeps_extras` | None | The record only |
| The viewer lists sessions every 5 seconds and looks for machines every 60 seconds | [Workspace: Machines](../ev-view/workspace.md#machines) | Model only (`ev-live/src/source/client.rs`) | data: `ev-live/tests/client.rs` `refresh_lists_now` | None | Listing uses an entity tag, so an unchanged directory costs a `304` |
| An unlisted machine keeps its rows marked lost, and is forgotten after a while | [Workspace: Machines](../ev-view/workspace.md#machines) | Model only | data: `client.rs` `a_machine_that_discovery_drops_is_lost_and_then_forgotten` | None | |
| A local server and viewer on different API versions fail with the `speaks API N` message | [Architecture: The client](../ev-view/architecture.md#the-client) | Model only | data: `client.rs` `an_api_mismatch_is_the_local_machines_lost_reason` | None | |
| More has one "Machine: NAME" entry per machine and "Connect machine..." | [Workspace: Machines](../ev-view/workspace.md#machines) | Missing | None | None | See [panels](parity-panels.md) |
| Click a row, Cmd-K, `ev view open ID` or Cmd-J opens an existing session; with none waiting Cmd-J reports `Nothing needs you` | [Workspace: Open and create sessions](../ev-view/workspace.md#open-and-create-sessions) | Missing | None | None | The launch request is parsed (see [launch](parity-launch.md)) |
| Cmd-N, New or Go > Home shows "What would you like to do?"; opening it creates nothing; the session is created on send | [Workspace: Open and create sessions](../ev-view/workspace.md#open-and-create-sessions) | Missing | None | None | |
| Cmd-Shift-N or More > New in directory... picks a machine, then "Start without a project" or an absolute or `~` path | [Workspace: Open and create sessions](../ev-view/workspace.md#open-and-create-sessions) | Missing | None | None | |
| `/new` starts a session in the current directory; `ev view DIR` creates one on the local server | [Workspace: Open and create sessions](../ev-view/workspace.md#open-and-create-sessions) | Missing | None | None | |
| New carries the current project and machine filters; while the server prepares a session the page takes the first message | [Workspace: Open and create sessions](../ev-view/workspace.md#open-and-create-sessions) | Missing | None | None | |
| A "Start without a project" folder is `sessions/general/SESSION_ID` in the server's state directory, mode 0700, never removed | [Workspace: Open and create sessions](../ev-view/workspace.md#open-and-create-sessions) | Missing | None | None | Server behavior; the viewer only requests it |
| A machine page or the project catalog replaces the conversation; Esc returns to the last conversation | [Workspace: Open and create sessions](../ev-view/workspace.md#open-and-create-sessions) | Missing | None | None | |

## Tabs and columns

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Every open conversation has a tab; terminal, file and Changes tabs open in the focused column | [Workspace: Tabs](../ev-view/workspace.md#tabs) | In progress | unit: `ev-desk/src/record/workbench/tests.rs` `unknown_tabs_and_fields_survive` | None | The record knows the tab kinds |
| A session has at most one Changes tab, titled `Changes: TITLE`; opening it again focuses it; closing the conversation closes it | [Workspace: Tabs](../ev-view/workspace.md#tabs) | Missing | None | None | |
| Cmd-Shift-] and Cmd-Shift-[ go to the next and previous tab across columns | [Workspace: Tabs](../ev-view/workspace.md#tabs) | In progress | None | None | Reserved keys |
| Cmd-1 to Cmd-8 pick a tab of the focused column; Cmd-9 the last | [Workspace: Tabs](../ev-view/workspace.md#tabs) | In progress | None | None | Reserved keys |
| Cmd-Alt-Shift-Left and Right move the tab within its column | [Workspace: Tabs](../ev-view/workspace.md#tabs) | In progress | None | None | |
| Cmd-W closes the most specific thing: a terminal, file or Changes tab, then an open draft editor, then the conversation tab | [Workspace: Tabs](../ev-view/workspace.md#tabs) | In progress | None | None | Ctrl-W is reserved too |
| Closing a conversation tab keeps the conversation; closing a terminal tab ends the terminal | [Workspace: Tabs](../ev-view/workspace.md#tabs) | In progress | None | None | |
| Cmd-Shift-T reopens the last of the 12 closed tabs the viewer remembers | [Workspace: Tabs](../ev-view/workspace.md#tabs) | In progress | None | None | |
| At most 12 conversations stay open; the 13th closes the one used longest ago that is not visible and holds no local work | [Workspace: Tabs](../ev-view/workspace.md#tabs) | In progress | data: `ev-live/tests/hub.rs` `close_keeps_the_newest_closed_follows_and_cancels_the_rest` | None | The hub keeps recently closed follows; the 12-tab rule is not tested |
| Closed tabs' follows stop; open tabs and the children they show are followed | [Architecture: Entities](../ev-view/architecture.md#entities) | Model only (`ev-live/src/hub.rs`) | data: `hub.rs` `open_never_waits_for_the_source` | None | |
| Cmd-[ and Cmd-] go back and forward through up to 32 visits | [Workspace: Tabs](../ev-view/workspace.md#tabs) | Missing | None | None | |
| A column shows one tab at a time and is 400 to 1600 points wide, 560 when new; too many columns scroll sideways | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | None | None | |
| Move Session Beside (Cmd-Alt-Right) and Move Tab Beside (Cmd-Alt-Up) move the tab to the next column, creating one at the end | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | None | None | |
| Cmd-Ctrl-Alt-Right and Left move the tab one column over, wrapping; with one column they create a second | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | None | None | |
| Cmd-Alt-] and Cmd-Alt-[ move focus to the neighboring column | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | None | None | |
| Cmd-Alt-= and Cmd-Alt-- widen and narrow the focused column by 40 points | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | None | None | |
| Cmd-Alt-S swaps the focused column with the next | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | None | None | |
| Cmd-Alt-Down and Cmd-Alt-W merge the focused column into its neighbor | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | None | None | |
| Dropping a tab on the middle third of a column moves it there; on the left or right third it makes a new half-width column | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | toolkit: `ev-ui/tests/interaction.rs` `files_dropped_go_to_the_app_with_the_node_under_them` | None | The test covers file drops; the toolkit has a drag payload |
| Dragging the edge between two columns resizes them | [Workspace: Columns](../ev-view/workspace.md#columns) | In progress | toolkit: `interaction.rs` `a_drag_continues_outside_the_node` | None | |
| The sidebar resizes from 200 to 480 points (272 default), the inspector from 220 to 640 (280 default) | [Workspace: Sidebar and inspector widths](../ev-view/workspace.md#sidebar-and-inspector-widths) | Implemented (`ev-desk/src/record/layout.rs`) | unit: `layout.rs` `clamping_bounds_both_widths` | None | Clamping only; no drag |
| Dragging either below 150 points hides it; it returns at its earlier width | [Workspace: Sidebar and inspector widths](../ev-view/workspace.md#sidebar-and-inspector-widths) | In progress | None | None | |

## What persists

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| `view-layout.json` holds the widths, whether each shows, and Compact; the old viewer's file reads | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented (`ev-desk/src/record/layout.rs`) | unit: `layout.rs` `the_old_viewers_file_reads` | None | |
| A layout record with a field of the wrong type reads as unusable, not partial | [Architecture: Local presentation state](../ev-view/architecture.md#local-presentation-state-is-not-an-authority) | Implemented | unit: `layout.rs` `a_wrong_type_makes_the_record_unreadable_not_partial` | None | |
| `workbench.json` holds columns, widths, tabs, the focused tab, and per session the scroll position, folds and draft | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented (`ev-desk/src/record/workbench.rs`) | unit: `workbench/tests.rs` `the_old_viewers_file_reads` | None | Pending attachments are not modeled |
| Folds and the scroll anchor are keyed by row id here, by index in the old viewer | [Architecture: Local presentation state](../ev-view/architecture.md#local-presentation-state-is-not-an-authority) | Implemented | unit: `workbench/tests.rs` `old_index_keyed_state_is_ignored_but_kept` | None | The old viewer's state survives a rewrite |
| A rewrite round-trips the old file exactly; unknown tabs and fields survive | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented | unit: `workbench/tests.rs` `a_rewrite_round_trips_the_old_file_exactly` | None | |
| The old viewer reads a layout, seen record and workbench written here | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented (`ev-desk/src/record/compat.rs`) | unit: `compat.rs` `the_old_viewer_reads_a_workbench_written_here` | None | Needed for rollback |
| The workbench saves within 750 ms of a change and restores at the next launch | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented (`ev-desk/src/record/recorder.rs`) | unit: `recorder/tests.rs` `a_file_is_written_after_the_delay_without_a_flush` | None | Differs: the recorder waits 250 ms |
| Terminal tabs restore by identity; a Changes tab restores with its session's tab; file tabs are not restored | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Missing | None | None | The record keeps the tab kinds |
| A draft over 64 KiB is stored as a recovery file; after a restart `Oversized draft needs recovery`; File > Recovery Drafts (Cmd-Alt-Shift-R) returns it | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Missing | None | None | The record has an inline draft only; no recovery file or panel |
| An unreadable workbench shows `Workbench restoration unavailable` and stops saving so the record stays | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Model only (`Loaded::Unusable`, `set_aside`) | unit: `workbench/tests.rs` `load_distinguishes_missing_ready_and_unusable` | None | No message |
| A workbench file over its limit is not written | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented | unit: `workbench/tests.rs` `encode_refuses_a_file_over_the_limit` | None | The 4 MiB limit is new |
| `view-seen.json` holds what you last saw of each session; the first run marks nothing unread | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented (`ev-desk/src/record/seen.rs`) | unit: `seen.rs` `load_starts_now_when_there_is_no_record` | None | Pruned after 60 days (new) |
| Writes are atomic and private (mode 0600 in a 0700 directory); a failed write keeps the old record | [Architecture: Local presentation state](../ev-view/architecture.md#local-presentation-state-is-not-an-authority) | Implemented (`ev-desk/src/record/atomic.rs`) | unit: `atomic.rs` `a_failed_write_keeps_the_old_record` | None | |
| A missing or unreadable record reads as empty | [Architecture: Local presentation state](../ev-view/architecture.md#local-presentation-state-is-not-an-authority) | Implemented | unit: `atomic.rs` `unreadable_records_read_as_none` | None | |
| Pending forks and review drafts live in `view-fork-intents/` and `view-reviews/` | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented (`small.rs`) | unit: `small.rs` `fork_intents_save_durably_load_and_remove` | None | See [panels](parity-panels.md) |
