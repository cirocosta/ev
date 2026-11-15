# Parity: commands

Key bindings, text editing keys, the shortcut settings and file, the
palette, and slash commands. How to read the columns is in
[Parity](parity.md). Paths are relative to `crates/`.

What exists: `ev-desk/src/shortcuts/` holds the catalog (38 commands
with their IDs, default keys and scopes), the reserved keys, the
validation with the old messages, and the shortcuts file. `keys.rs` runs
the catalog's actions through one table (`COMMANDS`); a command whose
feature is not built says so in the status bar (`Action::Unbuilt`). The text field in `ev-ui` implements the
editing keys. The palette, the slash commands and the Shortcuts page are
not built. Tab, pane and column actions are rows of
[workspace](parity-workspace.md); search keys are in
[feed](parity-feed.md).

## Shortcut catalog and file

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The 33 application and 5 message box commands have the documented IDs, names and default keys | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented (`ev-desk/src/shortcuts/catalog.rs`) | unit: `ev-desk/src/shortcuts/tests.rs` `the_defaults_are_the_documented_table`; unit: `ev-desk/src/keys.rs` `every_catalog_command_has_an_action` | None | Every command has an action in `keys.rs` |
| A key press finds its command, and a binding works on other layouts by physical key | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented (`ev-desk/src/shortcuts.rs`, `keys.rs`) | interaction: `ev-desk/tests/commands.rs` `a_changed_binding_moves_the_key_and_frees_the_old_one`; unit: `shortcuts/tests.rs` `bindings_work_on_other_layouts_by_physical_key` | None | The layout rule is new; the user's changed bindings apply at start, not live |
| A key applies by scope: everywhere, everywhere but a terminal (Toggle Changes), or only in the message box | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented (`Scope`, `Keys::action`) | unit: `shortcuts/tests.rs` `scope_decides_where_a_key_applies` | None | The window has no terminal, so Toggle Changes applies everywhere |
| Fixed keys (Cmd-Shift-], Cmd-Shift-[, Cmd-1 to 9, Cmd-[, Cmd-], Cmd-F, Cmd-S, Ctrl-W) and the text editing keys cannot be assigned | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented (`catalog.rs::reserved`, `keys.rs::FIXED`) | interaction: `ev-desk/tests/commands.rs` `fixed_keys_stay_fixed_whatever_the_bindings`; unit: `catalog.rs` `reserved_keys_follow_the_documented_tables` | None | Cmd-L also focuses the message box: the new viewer's own alias, lost to any binding |
| Outside the message box, Enter, Cmd-Enter, Shift-Enter and Esc keep their meaning and cannot be assigned; message box commands may use them | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented | unit: `shortcuts/tests.rs` `composer_commands_may_use_keys_the_app_cannot` | None | |
| An application shortcut must include Cmd or Ctrl: `Application shortcuts require Command or Control to protect typing.` | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented (`Keymap::new`) | unit: `shortcuts/tests.rs` `the_documented_refusals_use_the_documented_words` | None | |
| A printable or Space message box shortcut must include Cmd or Ctrl; Enter and Esc may stand alone | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented | unit: same test | None | |
| A reserved key is refused: `That shortcut is reserved for text editing, file editing, or tab navigation.` | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented | unit: same test | None | |
| Two actions cannot share a key: `Quit conflicts with Open Settings.` | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented | unit: `shortcuts/tests.rs` `an_override_replaces_the_default_and_frees_it` | None | The later command's name comes first; the doc's example order follows the catalog |
| A shortcut is one keystroke, never a chord | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented (`chord.rs`) | unit: `shortcuts/chord/tests.rs` `errors_carry_the_user_facing_text` | None | |
| `view-shortcuts.json` holds only changed bindings as ID to key; `null` is no key; keys are lowercase names joined by `-` | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented | unit: `shortcuts/tests.rs` `the_file_round_trips_and_holds_only_changes` | None | |
| The documented example file loads; a hand-written file is normalized and checked as a whole | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented | unit: `shortcuts/tests.rs` `the_documented_example_file_loads` | None | |
| An unknown ID is an error: `Unknown shortcut app.zoom. Correct the file and Reload.`; an invalid file leaves the bindings in use unchanged | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented (`Keymap::decode`) | unit: `shortcuts/tests.rs` `a_hand_written_file_is_normalized_and_checked` | None | |
| The retired ID `app.expand_children` is dropped on load | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Implemented | unit: `catalog.rs` `retired_ids_are_not_in_the_catalog` | None | Not in the old docs |
| Reset restores the default; Clear leaves no key; a changed row reads `Modified` | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Model only (`Keymap::reset`, `Binding::modified`) | unit: `shortcuts/tests.rs` `null_means_no_key_and_reset_means_default` | None | No Settings page |
| Settings > Shortcuts: search matches names, IDs and keys; Record, Save and Cancel capture a key | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Missing | None | None | `Keymap::holder` supports a warning before saving |
| A change applies at once to every window and the menu bar | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Missing | None | None | |
| "Retry / Reload" rereads the file; a save fails with `Shortcuts changed on disk. Reload before saving again.` if the file changed | [Commands: Change a shortcut](../ev-view/commands.md#change-a-shortcut) | Missing | None | None | The message is not in the tree |
| The palette lists actions in catalog order with names and current keys | [Commands: Palette](../ev-view/commands.md#palette) | Model only (`Keymap::bindings`) | unit: `shortcuts/tests.rs` `the_list_for_a_palette_is_in_catalog_order_with_names` | None | |
| The menu bar shows the actions with their keys; Start or End Voice and Focus Message Box live in the View and Go menus; Go has Home | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Missing | None | None | `ev-host` can set menus |

## Application shortcut actions

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Cmd-Q quits the viewer | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented (`ops.rs::run`) | interaction: `ev-desk/tests/commands.rs` `a_key_runs_the_action_of_its_command` | None | |
| Cmd-, opens Settings; Cmd-R toggles the inspector | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented | interaction: `ev-desk/tests/commands.rs` `a_key_runs_the_action_of_its_command`, `the_right_panel_toggles_with_its_key` | None | The Settings page is a stub |
| Cmd-N opens the new session page; Cmd-Shift-N opens the new directory session page | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented | interaction: `ev-desk/tests/commands.rs` `a_key_runs_the_action_of_its_command` | None | See [workspace](parity-workspace.md) |
| Cmd-J opens the next session that needs you | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented (`ops.rs::open_next_needing`) | interaction: `ev-desk/tests/commands.rs` `next_session_needing_you_walks_the_sessions_that_wait_and_wraps`, `next_session_needing_you_says_so_when_none_does` | None | Orders by the sidebar's marks; says `Nothing needs you` as the old viewer does |
| Cmd-M minimizes the window | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented | interaction: `ev-desk/tests/commands.rs` `minimize_asks_the_host_to_minimize_the_window` | None | |
| Cmd-Alt-Shift-R opens Recovery Drafts | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Missing | None | None | The key says `Recovery Drafts is not built yet` (`a_command_whose_feature_is_not_built_says_so`) |
| Toggle Files opens the inspector on Files and moves focus there; with Files showing it hides the inspector | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | In progress (`ops.rs::toggle_files`) | interaction: `ev-desk/tests/commands.rs` `toggle_files_opens_the_panel_on_files_and_hides_it_when_it_shows_files` | None | The tree has no keyboard yet, so focus does not move there |
| Toggle Changes opens the session's Changes tab or focuses it, never closes it; in a terminal Cmd-Shift-C copies | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Missing | None | None | The key says `Toggle Changes is not built yet`; the scope rule is in the catalog |
| Toggle File Preview switches a Markdown file between editor and preview; for other files it does nothing | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Missing | None | None | No file tab exists, so the key does nothing |
| Ctrl-` opens the terminal; Cmd-T opens another | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Missing | None | None | The keys say `New Terminal is not built yet`; see [panels](parity-panels.md) |
| Start or End Voice and Focus Message Box have no default key | [Commands: Application shortcuts](../ev-view/commands.md#application-shortcuts) | Implemented (`catalog.rs`) | unit: `shortcuts/tests.rs` `the_defaults_are_the_documented_table` | None | Focus Message Box runs; Start or End Voice says it is not built |
| Send Message, Queue Message, Insert Newline and Stop Turn run from their keys in the message box, as the reader changed them | [Commands: Message box shortcuts](../ev-view/commands.md#message-box-shortcuts) | Implemented (`chrome/composer.rs`, `keys.rs::composer_action`) | interaction: `ev-desk/tests/commands.rs` `a_changed_send_key_sends_and_enter_inserts_a_newline`, `a_changed_queue_key_queues_and_the_old_one_does_not`, `a_changed_newline_key_inserts_a_newline_where_shift_enter_still_does`, `a_changed_stop_key_stops_the_turn_and_esc_only_leaves_the_box` | None | Shift-Enter and Alt-Enter keep inserting a newline in the field after a change; the defaults are proved by `tests/composer.rs` |
| Ctrl-G edits the message in the draft editor | [Commands: Message box shortcuts](../ev-view/commands.md#message-box-shortcuts) | Missing | None | None | The key says `Edit Message in Editor is not built yet` |

## Text editing keys

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Arrows move the cursor; Alt-Left and Alt-Right move by word; Cmd-Left, Home, Cmd-Right, End go to line start or end; Cmd-Up and Cmd-Down go to text start or end | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented (`ev-ui/src/text_field/keys.rs`) | toolkit: `ev-ui/src/text_field/buffer.rs` `words_skip_spaces_and_punctuation` | None | No per-key test of every combination |
| Shift with those keys extends the selection; Cmd-A selects all | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented | toolkit: `ev-ui/tests/text_field_edit.rs` `the_model_api_edits_the_text` | None | |
| Backspace and Delete delete; Alt-Backspace deletes a word; Cmd-Backspace deletes to line start | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented | toolkit: `text_field_edit.rs` `a_run_of_backspaces_is_one_step` | None | |
| Cmd-C, Cmd-X, Cmd-V copy, cut, paste | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented | toolkit: `text_field_edit.rs` `cut_copies_and_deletes` | None | Also on other layouts by key position |
| Tab accepts the highlighted suggestion | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Missing | None | None | Tab moves focus; no suggestion list exists |
| Undo and redo (not documented for the message box) | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented | toolkit: `text_field_edit.rs` `undo_restores_the_selection_before_and_redo_the_one_after` | None | New behavior of the field |
| Text composed with an input method commits as one step | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Implemented | toolkit: `ev-ui/tests/text_field_ime.rs` `a_multi_step_composition_with_inner_selection_commits_as_one_step` | None | Not exercised with a real input method |

## Palette

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Cmd-K opens the palette in All; Cmd-P opens it in Files when a session is open; the same key, Esc or a click outside closes it | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| Sessions scope lists every listed session, most recently used tabs first; Enter opens it | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | The directory has the sessions |
| Commands scope lists the slash commands when a session is open; Enter writes the command into the box without running it | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| Actions scope lists every action but Open Palette with its key; Enter runs it | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| Machines scope lists each machine; Enter opens its page | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| Files scope lists the files of the open session's workspace; Enter opens one | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| All searches every scope except Files; scope changes by click, Ctrl-1 to Ctrl-6 or the prefixes `session:`, `command:`, `action:`, `machine:`, `file:` | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| An empty query shows suggestions; the open session and archived sessions appear only once you type | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| Each query word, case-insensitive, must match the name or context (project, machine, status, directory, ID); a match is exact, prefix, inside or an abbreviation | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| An exact name ranks first; a name match ranks above a context-only match | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |
| Up and Down wrap; Enter or Tab runs the row; if a refresh removes the selected row Enter does nothing | [Commands: Palette](../ev-view/commands.md#palette) | Missing | None | None | |

## Slash commands

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Typing `/` shows the commands as chips above the field; names that start with the text come first, then names that contain it | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| Up and Down move the highlight; Enter or Tab takes it; Esc clears the box; a click takes it | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| The footer describes the highlighted command, reads "Unavailable" when it cannot run, or says how to clear the box | [Composer: Slash commands](../ev-view/composer.md#slash-commands) | Missing | None | None | |
| A command runs only from a chip; `/new later` is not a command and is sent as a message | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| With no match Enter shows `No command matches; Esc to clear the box` | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| At most 12 suggestions show; `/model` and `/effort` list the provider's values and mark the one in use; `/goal` and `/voice` offer only what applies | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/goal`, `/plan`, `/stop`, `/compact` and `/voice` keep their text until the server accepts; `/fork` turns it into the prompt; others clear at once | [Composer: Slash commands](../ev-view/composer.md#slash-commands) | Missing | None | None | |
| When another client has control the first Enter arms the command with `Press Enter again to take control and stop the turn.` | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/new` starts a session in this directory | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/model NAME` switches the model from the next message | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/effort LEVEL` switches the reasoning effort | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/stop` stops the running turn; without one it reports `No turn is running` | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Model only (`Command::Interrupt`) | data: `ev-live/tests/firehose.rs` `an_interrupt_ends_the_turn_and_a_claim_names_the_client` | None | The message is not built |
| `/goal TEXT`, `pause`, `resume`, `clear`, `edit TEXT` | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/goal · unavailable` with the reason when the server has no judge; pause and clear still work | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/plan`, `/plan on`, `/plan off`, `/plan implement` | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | See [panels](parity-panels.md) |
| `/compact` compacts once with no model answer and waits for a running turn | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | `Submit` cannot carry a compaction |
| `/voice` and its `on`, `off`, `mute`, `unmute` forms | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/fold` and `/unfold` fold and unfold every turn without touching Compact | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | The surface can fold rows by id |
| `/timeline` shows or hides the timeline | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/changes` opens Changes in a tab or focuses it | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/files` browses the workspace files | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/search` searches this chat | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/fork [PROMPT]` opens the fork composer from the last message | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/rename` renames the session | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/archive` archives at once with no confirmation and removes the managed workspace | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
| `/help` lists the commands by writing `/` into the box | [Commands: Slash commands](../ev-view/commands.md#slash-commands) | Missing | None | None | |
