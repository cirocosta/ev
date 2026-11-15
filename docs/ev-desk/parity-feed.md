# Parity: feed

The scrolling record of one session: turns, messages, tool calls, shell
output, activity groups, approvals, questions, reading position, search,
copy, and review comments. How to read the columns, and what `Model
only` and `Test` mean, is in [Parity](parity.md). Paths are relative to
`crates/`.

The data plane produces most feed rows (`ev-live/src/row/`), and its
golden dumps show them. Nothing draws them: the feed cards are on a
branch that is not merged. Where a row says `Model only`, the data
exists and the card does not.

## Turns and setup

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A turn header shows "Turn N", the start time, and `running`, `failed` or `interrupted` when not finished normally | [Feed: Turns](../ev-view/feed.md#turns) | Model only (`ev-live/src/row/turn.rs`) | data: `ev-live/tests/golden.rs` `every_fixture_matches_its_golden_dump` | None | No card |
| A click on the turn header folds the turn to one line with the first line of its prompt | [Feed: Turns](../ev-view/feed.md#turns) | Implemented (`ev-desk/src/feed/paint/turn.rs`) | unit: `ev-desk/tests/turns.rs` `every_turn_opens_with_the_session_and_a_click_on_the_header_folds_one`; `tests/paint.rs` `a_turn_header_shows_its_number_time_and_state_and_folds_on_click` | None | The folded header shows the first line of the prompt in the rule's place |
| "Prompt" at the right of the header opens the instructions and prompt the model received | [Feed: Turns](../ev-view/feed.md#turns) | Missing | unit: `tests/paint.rs` `a_turn_header_has_a_dim_prompt_control_that_does_not_fold_the_turn` | None | Model gap: `TurnHead` holds the first line of the prompt and the snapshot no instructions, so the control is drawn dim and does nothing (`feed/paint/turn.rs`) |
| A finished turn ends with "Worked for 2m 5s", the input and output token counts, and the cost when recorded | [Feed: Turns](../ev-view/feed.md#turns) | Model only (`ev-live/src/row/entries.rs`) | data: `ev-live/tests/feed.rs` `a_turn_ends_with_its_time_tokens_error_or_missing_key` | None | |
| A failed turn adds its error to the end line | [Feed: Turns](../ev-view/feed.md#turns) | Model only (`TurnEndRow.error`) | data: same test | None | |
| A turn that sent nothing for want of an API key ends with "No API key for connection ID" | [Feed: Turns](../ev-view/feed.md#turns) | Model only (`TurnEndRow.missing_key`) | data: same test | None | |
| "Open connection settings" opens Settings on Providers with the machine and connection selected; unsaved edits stay | [Feed: Turns](../ev-view/feed.md#turns) | Missing | None | None | Needs the Settings window |
| `/compact` on a connection with no key ends the same way, not with "Compaction failed" | [Feed: Turns](../ev-view/feed.md#turns) | Model only (`entries.rs`) | None | None | The code skips the error text; no test names it |
| Opening a session opens every turn once; later only each new turn opens, and chosen folds stay | [Feed: Turns](../ev-view/feed.md#turns) | Implemented (`ev-desk/src/feed/model.rs`: a turn defaults to open; the reader's folds are keyed by row id) | unit: `ev-desk/tests/turns.rs` `a_new_turn_opens_and_the_folds_the_reader_chose_stay` | None | |
| A setup line before the first turn shows the workspace and its state | [Architecture: The view model](../ev-view/architecture.md#the-view-model) | Model only (`SetupLine`) | data: `ev-live/tests/golden.rs` `every_fixture_matches_its_golden_dump` | None | |
| Compaction, close, discard, error and mail notes show between turns with the product's words | [Feed: How events become rows](../ev-view/feed.md#how-events-become-rows) | Model only (`NoteRow`) | data: `ev-live/src/row/entries/tests.rs` `every_note_has_a_row_with_the_products_words` | None | |
| Long content is many rows of at most 40 lines | [Feed: How events become rows](../ev-view/feed.md#how-events-become-rows) | Model only (`ev-live/src/row/blocks.rs`) | data: `ev-live/tests/feed.rs` `no_row_has_more_than_40_lines` | None | New rule of the data plane, not an old one |

## Messages and answers

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A prompt longer than 9 lines shows its first 6 with "Show more (N lines)" | [Feed: Messages](../ev-view/feed.md#messages) | Implemented (`ev-desk/src/feed/paint/message.rs` `prompt_clips`, `paint/text.rs`) | unit: `ev-desk/tests/messages.rs` `a_prompt_of_ten_lines_is_cut_to_six_and_one_of_nine_is_not`; `tests/paint.rs` `a_cut_prompt_paints_six_lines_and_show_more_and_an_open_one_ends_with_show_less` | None | The model dropped the blank lines between paragraphs, so each paragraph break counts as one line |
| "Show less" folds a long prompt again | [Feed: Messages](../ev-view/feed.md#messages) | Implemented (`ev-desk/src/feed/view.rs` `toggle`) | unit: `messages.rs` `show_more_opens_the_whole_prompt_and_show_less_folds_it_again` | None | The fold is the cut row's, kept under the prompt's first row |
| Attached images show as thumbnails; a click previews one | [Feed: Messages](../ev-view/feed.md#messages) | Missing | None | None | The row model has no attachment row |
| An answer renders its Markdown (paragraphs, headings, lists, quotes, tables, code, rules, images) | [Feed: Messages](../ev-view/feed.md#messages) | Model only (`ev-live/src/row/markdown.rs`) | data: `ev-live/tests/markdown.rs` `blocks_and_spans_of_a_table_of_inputs` | None | Blocks and spans, not pixels; see [documents](parity-documents.md) |
| The latest answer is always shown in full | [Feed: Messages](../ev-view/feed.md#messages) | Implemented (`ev-desk/src/feed/view/cuts.rs` `track_latest`) | unit: `messages.rs` `an_older_tall_answer_is_cut_and_the_latest_answer_is_always_whole`; `an_answer_that_was_the_latest_stays_open_when_a_newer_one_arrives` | None | An answer that was the latest while the reader was here stays open, with View less, as in the old viewer |
| An older answer taller than 240 px shows a preview with "View more"; "View less" folds it | [Feed: Messages](../ev-view/feed.md#messages) | Implemented (`feed/view/cuts.rs` `judge_answers`, `paint/message.rs` `answer_cut`) | unit: `messages.rs` `view_more_opens_an_older_answer_and_view_less_folds_it_again`; `tests/paint.rs` `a_cut_answer_says_view_more_under_the_cut_row_and_view_less_under_the_last` | None | The preview ends with the block in which the 240th pixel falls (no partial block); it uses the surface's heights, a guess until a row is prepared; an answer is judged once its rows are laid out |
| An answer cut short by a stop is marked "Interrupted" | [Feed: Messages](../ev-view/feed.md#messages) | Model only (`TextBlock.interrupted`) | data: `ev-live/tests/golden.rs` (`interrupted.txt`, `edge.txt`) | None | |
| While the model writes, streamed text shows at the end of the running turn and the recorded answer replaces it | [Feed: Messages](../ev-view/feed.md#messages) | Model only (`ev-live/src/row/stream.rs`) | data: `ev-live/tests/rows.rs` `the_stream_tail_grows_and_the_recorded_message_takes_its_id` | None | The recorded message keeps the stream's row id |
| A long live paragraph or code fence streams in bounded rows | [Architecture: Applying a batch](../ev-view/architecture.md#applying-a-batch) | Model only (`stream.rs`, cut at 2048 bytes) | data: `ev-live/tests/stream_cut.rs` `a_long_paragraph_streams_in_bounded_final_rows` | None | New rule; the old viewer re-laid out the whole answer |
| A long live list, quote or table streams in bounded rows | [Architecture: Applying a batch](../ev-view/architecture.md#applying-a-batch) | Missing | data: `stream_cut.rs` `text_that_is_not_one_long_paragraph_or_fence_is_not_cut` | None | Known gap: they are not cut, so one row grows with the text |
| Inline marks (bold, link, code) that span a cut show unbroken | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | Known gap: a mark does not span a cut |
| A streamed frame that was missed leaves the text as it was until the recorded message arrives | [Architecture: The cursor subscription](../ev-view/architecture.md#the-cursor-subscription) | Model only (`SessionSnap.gap`) | data: `ev-live/tests/snapshot.rs` `the_controller_the_gap_and_the_activity_follow_the_frames` | None | |
| Right-to-left text lays out correctly | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | Known gap in `ev-draw` and `ev-ui` text |

## Tool calls

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A neutral verb draws in muted ink, its target in faint ink, a path faint as a whole; outcome, link and diff colors stay distinct | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Missing | None | None | The model is semantic; no painter |
| A tool call is one line: chevron, icon, verb, hint | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`ToolLine`) | data: `ev-live/tests/feed.rs` `a_tool_line_has_its_hint_state_reason_and_counts` | None | No icon set exists |
| The verb follows the outcome: Editing, Edited, Attempted to edit, Skipped editing | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`row/tools.rs`) | data: `ev-live/tests/feed.rs` `every_tools_verbs_follow_the_outcome` | None | |
| A failed call shows its reason in red | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`ToolLine.reason`) | data: `feed.rs` `a_tool_line_has_its_hint_state_reason_and_counts` | None | Color is the painter's |
| A call skipped by new input shows `skipped for new input` | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`SKIPPED_REASON`) | data: same test | None | |
| A click on the line shows or hides the result | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Missing | None | None | The fold exists in `ev-ui`; no card |
| Long output previews at most 15 lines, with "Show full output" and "Show less" | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`OutputChunk.preview`) | data: `feed.rs` `output_is_chunked_and_capped` | None | |
| An expanded result lays out at most 20,000 bytes, then says how many characters remain | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`detail.rs` `CAP`) | data: same test | None | |
| `edit_file` and `write_file` show a diff with old and new line numbers | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`DiffChunk`) | data: `feed.rs` `diff_lines_carry_old_and_new_numbers` | None | |
| A diff opens by default when the file is inside the session's directory | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`items.rs`) | data: `feed.rs` `a_diff_of_another_directory_starts_closed_and_long_diffs_are_chunks` | None | |
| A diff longer than 11 lines shows 10 and "Show N more lines" | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Missing | None | None | The model chunks diffs at 40 lines |
| The diff's file name opens the file (tooltip "Open in editor") | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Missing | None | None | Needs the file editor |
| A test run adds "Ran 12 tests" with a row per file and case; failed ones start open | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`detail.rs::tests`) | data: `ev-live/tests/golden.rs` (`tests.txt`) | None | Cases of 100 ms or more carry a duration |
| `plan` shows the checklist at the turn's first call, updated in place; open while the turn runs, folded after | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`PlanRow`) | data: `feed.rs` `a_plan_row_stands_for_the_first_plan_call_and_updates_in_place` | None | |
| `subagent` shows the child session's steps under the call when opened | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`ChildRef`) | data: `ev-live/tests/rows.rs` `an_approval_and_a_subagent_show_as_rows` | None | The hub can follow a child; no inline child feed |
| A subagent row shows the delegation's status and task (Scheduled agent, Waited for) | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`ChildRef.status`) | data: `ev-live/tests/derive.rs` `delegation_updates_rewrite_spawn_rows_of_earlier_turns` | None | |
| `skill` is a link that opens the skill file instead of a copy of its text | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Missing | None | None | |
| "Recalled N memories" shows the facts ev showed the model | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`MemoryRow`) | data: `ev-live/tests/golden.rs` (`recall.txt`) | None | Lists 20 facts of 200 characters, then a count |
| A remote tool shows as `TOOL on SERVER`; `mcp_search` and `mcp_select_tool` have their own labels | [Feed: Tool calls](../ev-view/feed.md#tool-calls) | Model only (`hints.rs`) | None | None | |
| "Copy original arguments" and "Copy original result" on calls to external tools | [Feed: Copy](../ev-view/feed.md#copy) | Missing | None | None | |

## Shell output

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Later `shell` reports merge into the call that started the process: one command, one surface | [Feed: Shell output](../ev-view/feed.md#shell-output) | Missing | None | None | Known gap: each poll keeps its own row (`golden/continuous-shell.txt`) |
| A later report keeps its own row only when it failed, was interrupted or skipped, or has test results or attachments | [Feed: Shell output](../ev-view/feed.md#shell-output) | Missing | None | None | Depends on the merge |
| The folded surface shows up to three top-level statements, separated by `; ` | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`ev-live/src/row/shell.rs`) | data: `golden.rs` (`shell.txt`) | None | Known gap: textual, not grammar-based; no unit test of its own |
| A leading `set -e`, `-u`, `-x`, `-o pipefail` (and clusters) is setup, not preview; with nothing else the first line stays | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`shell.rs::is_setup`) | None | None | |
| `&&`, `\|\|` and pipelines stay; a trailing `&` ends its statement and the next follows after a space | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`shell.rs`) | None | None | |
| A standalone loop, conditional or function with a one-line header shows the header and an ellipsis | [Feed: Shell output](../ev-view/feed.md#shell-output) | Missing | None | None | Compound forms fall back to the first line |
| A heredoc shows only the invoking command | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`shell.rs`) | None | None | |
| One foreground `python` or `python3 -` with a quoted heredoc shows `python3 · embedded script`, keeping `-u` and `-B` | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`shell.rs::embedded_python`) | data: `golden.rs` (`shell.txt`) | None | |
| Command-scoped assignments over 24 characters show `env(N) ·` before the command | [Feed: Shell output](../ev-view/feed.md#shell-output) | Missing | None | None | |
| More statements end with `+N more`, never cut; a cut body ends with an ellipsis before the count | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`shell.rs::fit`, 96 columns) | None | None | |
| A multiline form the preview cannot read keeps its first line; the terminal title may add `+N lines` | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (fallback to the first line) | None | None | No `+N lines` suffix |
| Malformed syntax, an inline comment in a multiline construct, or a script over 16 KiB falls back to its first line | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`shell.rs`, `MAX_BYTES`) | None | None | |
| The expanded surface shows the exact command, its output, and a status | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`OutputKind::Command`) | data: `golden.rs` (`continuous-shell.txt`) | None | |
| Status "Failed · exit N" for a nonzero exit | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (`ToolLine.reason` `exit N`) | data: `feed.rs` `a_tool_line_has_its_hint_state_reason_and_counts` | None | |
| Status Completed, Running when last observed, Status not reported, Awaiting observation | [Feed: Shell output](../ev-view/feed.md#shell-output) | Missing | None | None | The model has `Background` and `Done` only |
| The viewer does not poll the process; output arrives only when the model checks | [Feed: Shell output](../ev-view/feed.md#shell-output) | Model only (no poll exists) | None | None | |
| The surface keeps the last 16 KiB, previews 12 lines or 1,600 bytes, "Show more · N bytes hidden" | [Feed: Shell output](../ev-view/feed.md#shell-output) | Missing | None | None | The model uses 15 lines and 20,000 characters |
| "Copy transcript" copies the command with the recorded output | [Feed: Shell output](../ev-view/feed.md#shell-output) | Missing | None | None | |
| "Original observations" lists each call with "Copy original result" and "Return to terminal" | [Feed: Shell output](../ev-view/feed.md#shell-output) | Missing | None | None | |

## Activity groups and thinking

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Consecutive tool calls and thinking fold under one header when the run has at least two visible items | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Model only (`ev-live/src/row/groups.rs`) | data: `feed.rs` `a_run_needs_two_items_and_an_answer_or_a_message_ends_it` | None | |
| An answer, your message, an approval, a question and its `ask`, a memory recall, a note, `session_send` or the plan row ends a run | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Model only | data: `feed.rs` `approvals_questions_notes_session_send_and_plans_end_a_run` | None | |
| Merged shell reports, diffs, test rows and child sessions do not count toward the two items | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Model only | None | None | Merged reports do not exist yet |
| Label: N commands, N memory actions, N tool calls, N thoughts; a mixed run adds the thought count | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Model only (`GroupHead.label`) | data: `feed.rs` `group_labels_name_memory_actions_and_mixed_calls` | None | |
| A group of only thoughts is "N thoughts" | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Model only | data: `feed.rs` `thoughts_count_in_a_group_and_a_group_can_be_only_thoughts` | None | |
| The header previews the last call while it has no result, else a tally of calls and test results | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Model only (`preview`, `tally`) | data: `feed.rs` `a_group_counts_failures_changes_and_elapsed_time` | None | |
| The header shows "N calls failed", lines added and removed, and the time from first start to last end | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Model only | data: same test | None | |
| The header icon shows running work while any item is live and a failure when a call failed | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Model only (`running`, `failed`) | None | None | No icon set exists |
| Groups start open; a click folds or opens one without changing the results you opened inside | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Implemented (`ev-desk/src/feed/model.rs` `default_fold`) | unit: `ev-desk/tests/compact.rs` `groups_start_open_and_compact_collapses_every_one_and_off_opens_every_one` | None | The viewer derives the product's default; the data plane's own closes a finished group |
| The Compact toggle in the session bar collapses every group in every turn and shows as selected | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Implemented (`ev-desk/src/chrome/header.rs`, `feed/view.rs` `set_compact`) | unit: `compact.rs` `groups_start_open_and_compact_collapses_every_one_and_off_opens_every_one` | None | The toggle is in the status line above the feed |
| While Compact is on, later groups (running turn, new turns, opened sessions, loaded subagent activity) start collapsed | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Implemented (`feed/model.rs` `default_fold`) | unit: `compact.rs` `compact_never_folds_a_turn_and_later_groups_start_collapsed` | None | |
| Compact never folds a whole turn and never hides an answer | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Implemented (`feed/model.rs`) | unit: `compact.rs` `compact_never_folds_a_turn_and_later_groups_start_collapsed` | None | |
| Turning Compact on collapses every group, including opened ones; turning it off opens every group | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Implemented (`feed/view.rs` `regroup`) | unit: `compact.rs` `groups_start_open_and_compact_collapses_every_one_and_off_opens_every_one` | None | |
| Opening a collapsed group while Compact is on opens it and turns Compact off; others stay collapsed | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Implemented (`app.rs` `release_compact`) | unit: `compact.rs` `opening_a_group_with_compact_on_turns_it_off_and_the_others_stay_collapsed` | None | Only the conversations open in tabs keep their other groups collapsed; groups of a session opened later start open |
| Jumping to an item opens its group and keeps Compact on; streaming and tab switches never change Compact | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Missing | None | None | `ev-ui` has `reveal` (`surface_folds.rs` `reveal_unfolds_ancestors_and_scrolls_the_minimum`) |
| Compact is one viewer-wide setting, remembered across launches; an old record loads with it off | [Feed: Activity groups](../ev-view/feed.md#activity-groups) | Implemented (`ev-desk/src/record/layout.rs`, `persist.rs`) | unit: `compact.rs` `compact_is_remembered_and_group_folds_of_the_other_setting_are_dropped`; `record/layout.rs` `released_compact_is_written_as_off` | None | Group folds chosen under the other setting are dropped on restore (`SessionState.compact`) |
| A thinking row is closed by default | [Feed: Thinking rows](../ev-view/feed.md#thinking-rows) | Model only (`items.rs`) | data: `feed.rs` `thoughts_count_in_a_group_and_a_group_can_be_only_thoughts` | None | |
| Labels: Thinking..., Thought for 3s (milliseconds under one second), Thought, Thought (interrupted) | [Feed: Thinking rows](../ev-view/feed.md#thinking-rows) | Model only (`ThinkingHead.label`) | data: same test (only "Thought for 2s") | None | The other labels have no test |
| "(capture limit reached)" follows the label when the server stopped recording the text | [Feed: Thinking rows](../ev-view/feed.md#thinking-rows) | Model only (`ThinkingHead.truncated`) | None | None | |

## Approvals and questions

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| An approval row shows "Requested approval", the tool, its effect (4 lines, "Show all (N more lines)"), Approve and Deny | [Feed: Approvals and questions](../ev-view/feed.md#approvals-and-questions) | Model only (`ApprovalRow`) | data: `feed.rs` `an_approval_and_a_question_settle_in_place` | None | The 4-line cut is a card rule |
| Approve and Deny send the decision; the row settles when the event arrives, not when the request returns | [Architecture: Requests go back through one worker](../ev-view/architecture.md#requests-go-back-through-one-worker) | Model only (`Command::Decide`) | data: `ev-live/tests/client.rs` `commands_reach_the_server_with_their_bodies` | None | No button |
| "Answering takes control from" the other client when another client controls the session | [Feed: Approvals and questions](../ev-view/feed.md#approvals-and-questions) | Model only (`SessionSnap.controller`) | data: `ev-live/tests/snapshot.rs` `the_controller_the_gap_and_the_activity_follow_the_frames` | None | |
| A decided approval folds to one line: Approved, Denied or the recorded reason, the tool, the first line of the effect | [Feed: Approvals and questions](../ev-view/feed.md#approvals-and-questions) | Model only | data: `ev-live/tests/derive.rs` `a_decision_updates_its_approval_row_wherever_it_is` | None | |
| A waiting question reads "Answer in composer"; a click answers it there | [Feed: Approvals and questions](../ev-view/feed.md#approvals-and-questions) | Model only (`QuestionRow`) | data: `ev-live/tests/snapshot.rs` `a_pending_question_carries_its_options` | None | |
| An answered question folds to "Asked 2 questions"; opening it shows your answers | [Feed: Approvals and questions](../ev-view/feed.md#approvals-and-questions) | Model only (`QueryRow.answer`) | data: `golden.rs` (`question.txt`) | None | |
| A withdrawn question shows its reason | [Showcase: Scenarios](../ev-view/showcase.md#scenarios) | Model only (`QuestionState::Withdrawn`) | data: `golden.rs` (`question.txt`) | None | |

## Reading position, reconnect, search, copy, comments

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The feed does not follow new output: new rows and streaming text leave your place | [Feed: Reading position](../ev-view/feed.md#reading-position-and-live-output) | In progress | toolkit: `ev-ui/tests/surface_anchor.rs` `rows_inserted_or_removed_above_do_not_move_the_anchor` | None | The anchor lives in `ev-ui`; its tail mode follows growth, which the product rule forbids |
| On open the feed scrolls once to your latest message, unless a position was saved or you scrolled | [Feed: Reading position](../ev-view/feed.md#reading-position-and-live-output) | In progress | None | None | |
| A down-arrow "Jump to latest" shows when the end is out of view and scrolls once without following | [Feed: Reading position](../ev-view/feed.md#reading-position-and-live-output) | In progress | toolkit: `surface_anchor.rs` `scrolling_up_leaves_the_tail_and_reaching_the_end_returns_to_it` | None | That toolkit test follows at the end |
| The scroll position and folds are saved per session and restored | [Workspace: What persists](../ev-view/workspace.md#what-persists) | Implemented (`ev-desk/src/record/workbench.rs`) | unit: `workbench/tests.rs` `folds_and_anchors_are_keyed_by_row_id_under_v2` | None | Keyed by row id; the old viewer keyed by index |
| A dropped connection resumes from the cursor with no gap and no repeat | [Architecture: The cursor subscription](../ev-view/architecture.md#the-cursor-subscription) | Model only (`ev-live/src/source/client/follow.rs`) | data: `ev-live/tests/client.rs` `a_dropped_connection_resumes_from_the_cursor_without_a_gap_or_a_repeat` | None | |
| A refused cursor (`Reset`) replays from zero; the rows stay on screen until the replay shows | [Architecture: The cursor subscription](../ev-view/architecture.md#the-cursor-subscription) | Model only (`Status::Replaying`) | data: `ev-live/tests/session.rs` `a_reset_keeps_showing_the_rows_until_the_replay_arrives` | None | |
| A lost connection shows at once; a reconnect does not reopen a closed session | [Architecture: The cursor subscription](../ev-view/architecture.md#the-cursor-subscription) | Model only (`Status::Lost`) | data: `session.rs` `a_lost_connection_shows_at_once_and_a_reconnect_does_not_reopen_a_closed_session` | None | |
| A session the server does not know yet is asked for again for about 20 seconds before it reads as missing | [Architecture: The cursor subscription](../ev-view/architecture.md#the-cursor-subscription) | Model only (`supervise.rs`, `GRACE`) | data: `ev-live/tests/hub.rs` `a_session_that_appears_late_is_followed_without_showing_missing` | None | |
| An unreadable event is skipped and the follow goes on | [Architecture: The cursor subscription](../ev-view/architecture.md#the-cursor-subscription) | Model only | data: `client.rs` `an_undecodable_event_is_unreadable_and_the_follow_goes_on` | None | |
| Search: Cmd-F, `/` with the feed focused, or `/search` turns the composer into "Search this chat" | [Feed: Search](../ev-view/feed.md#search) | Missing | None | None | |
| Matching is exact and case sensitive over messages, answers, the streaming answer, review comments, tool output (merged shell reports too) and folded groups | [Feed: Search](../ev-view/feed.md#search) | Missing | None | None | |
| Search keys: Enter keeps the query and focuses the feed; `n` and `N` move; `/` edits; Esc leaves and restores the draft and position | [Feed: Search](../ev-view/feed.md#search) | Missing | None | None | |
| The field shows `3/12`, `no match`, or a count ending in `+` at 100,000 matches; a query is limited to 4 KiB | [Feed: Search](../ev-view/feed.md#search) | Missing | None | None | |
| The copy icon on a message copies it without surrounding space; on an answer it copies the Markdown source | [Feed: Copy](../ev-view/feed.md#copy) | Implemented (`ev-desk/src/chrome/message.rs`, `feed/paint/message.rs` `source`) | unit: `ev-desk/tests/messages.rs` `hovering_a_message_shows_copy_and_a_dim_fork_and_copy_puts_its_source_on_the_clipboard` | None | Shown as the word Copy (no icon set exists); the answer's Markdown is rebuilt from its blocks, as the row keeps blocks and not the source |
| Selecting text in an answer or output panel with the pointer and pressing Cmd-C copies it | [Feed: Copy](../ev-view/feed.md#copy) | Missing | None | None | The text field copies; read-only selection across blocks does not exist |
| The fork icon beside the copy icon starts a fork from that message | [Feed: Copy](../ev-view/feed.md#copy) | Missing | unit: `messages.rs` `hovering_a_message_shows_copy_and_a_dim_fork_and_copy_puts_its_source_on_the_clipboard` | None | A dim Fork control is drawn beside Copy and does nothing: forks do not exist yet (see [panels](parity-panels.md)) |
| Hovering a block, diff line or range, prompt, tool call, test, plan step or question shows a comment button | [Feed: Comments](../ev-view/feed.md#comments) | Missing | None | None | |
| Draft comments show at their anchors with Edit and Delete | [Feed: Comments](../ev-view/feed.md#comments) | Missing | None | None | |
| Draft comments are saved per session in `view-reviews/` | [Feed: Comments](../ev-view/feed.md#comments) | Implemented (`ev-desk/src/record/small.rs`) | unit: `small.rs` `drafts_keep_comments_verbatim` | None | The record only |
| Sent comments are part of the session and show at their anchors in every viewer | [Feed: Comments](../ev-view/feed.md#comments) | Missing | None | None | |
