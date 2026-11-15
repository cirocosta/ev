# Parity: composer

The message box under the feed: sending, steering and queueing, control
of a session, modes, model and effort, attachments, mentions in a new
session, the answer form, review comments, the draft editor, and voice.
Slash commands and key rebinding are in [commands](parity-commands.md).
How to read the columns is in [Parity](parity.md). Paths are relative to
`crates/`.

What exists: the text field in `ev-ui` (editing, selection, undo, input
method, clipboard), the request path in `ev-live` (`Command::Submit` with
its `SubmitMode`, `Decide`, `Answer`, `Interrupt`, `Claim`, and an
`Outcome` for each request id), and the composer in
`ev-desk/src/chrome/composer.rs` that joins them: send, steer, queue,
stop, approvals, questions, control, and drafts. `Submit` has no field
for attachments, a review, a voice marker, a plan implementation or a
compaction.

## Sending

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The field's placeholder reads "Send a message" | [Composer](../ev-view/composer.md) | In progress | None | None | |
| Enter sends the message and starts a turn when none runs | [Composer: Keys](../ev-view/composer.md#keys) | In progress | data: `ev-live/tests/client.rs` `commands_reach_the_server_with_their_bodies` | None | The send path exists; the field is not wired |
| Enter during a turn steers it: the model gets the message at its next step and unstarted calls are skipped | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `command`) | interaction: `ev-desk/tests/composer.rs` `a_running_turn_shows_stop_and_enter_steers_and_cmd_enter_queues`, `ev-desk/tests/wire.rs` `enter_steers_and_cmd_enter_queues_on_the_wire_during_a_running_turn` | None | The wire `Input.mode` is `steer`; the wire test runs against the fake server, not a real turn |
| The empty field reads "Steer the running turn" while a turn runs | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `show`) | interaction: `ev-desk/tests/wire.rs` `enter_steers_and_cmd_enter_queues_on_the_wire_during_a_running_turn` | None |  |
| Cmd-Enter queues the message as its own turn after the current one | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `command`) | interaction: `ev-desk/tests/composer.rs` `a_running_turn_shows_stop_and_enter_steers_and_cmd_enter_queues`, `ev-desk/tests/wire.rs` | None | With no turn running both keys send `queue`: `with_no_turn_running_enter_and_cmd_enter_both_start_a_turn` |
| Shift-Enter inserts a newline | [Composer: Keys](../ev-view/composer.md#keys) | In progress | None | None | The text field supports it (`ev-ui/src/text_field/keys.rs`) |
| Cmd-V pastes text | [Composer: Keys](../ev-view/composer.md#keys) | In progress | toolkit: `ev-ui/tests/text_field_edit.rs` `paste_inserts_the_clipboard_over_the_selection` | None | |
| Cmd-V attaches a copied image | [Composer: Keys](../ev-view/composer.md#keys) | Missing | None | None | |
| Esc stops the running turn | [Composer: Keys](../ev-view/composer.md#keys) | Model only (`Command::Interrupt`) | data: `ev-live/tests/firehose.rs` `an_interrupt_ends_the_turn_and_a_claim_names_the_client` | None | The `composer.interrupt` binding is in the catalog |
| Esc first closes the topmost open panel over the feed, such as the timeline | [Composer: Keys](../ev-view/composer.md#keys) | Missing | None | None | |
| A "Stop" button in the composer stops the turn | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Model only (`Command::Interrupt`) | data: same test | None | |
| Input not yet run shows above the field as Sending, Steering or Queued | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Missing | None | None | `Requests` counts pending commands per session; the server's recorded state is not shown |
| A recorded pending row has "Remove pending input" that discards it before it runs | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Missing | None | None | |
| Removing a pending input never takes control, is refused for an input that is not owned, closed or not recorded, is not repeated, and removes the row only when the discard event arrives | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Missing | None | None | Old test: `discard_dispatch_requires_accepted_input_and_never_takes_control`. |
| A model or effort you pick applies from the next message | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Missing | None | None | |
| A failed send puts the text and images back and says `Could not send: <error>. Your message is back in the box.` | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `observe`) | interaction: `ev-desk/tests/composer.rs` `a_failed_send_keeps_the_draft_says_why_and_the_retry_reuses_the_input_id`, `two_failed_commands_finishing_before_the_ui_looks_do_not_clear_the_draft` | None | Decided from the outcome of the composer's own request id; images wait for attachments |
| An unchanged retry reuses the input id, so a message that arrived is not recorded twice | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `send`) | interaction: `ev-desk/tests/composer.rs` `a_failed_send_keeps_the_draft_says_why_and_the_retry_reuses_the_input_id` | None |  |
| A retry mints a new input id when the text, the attachments or the review differ from the failed input | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Missing | None | None | Defined by the old code: `send_id` in `ev-view/src/session/composing.rs`. |
| When a send is accepted, only the accepted submission is cleared: text typed, images attached and settings picked while the request was outstanding stay | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `remainder`) | interaction: `ev-desk/tests/composer.rs` `text_typed_while_a_send_is_outstanding_stays_after_it_is_accepted`, `a_successful_send_does_not_wait_for_an_unrelated_command_that_is_pending` | None | Text only; images and settings wait for their features |
| When a send fails, the failed text comes back without losing what was typed meanwhile | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `stack`) | interaction: `ev-desk/tests/composer.rs` `a_failed_send_keeps_what_was_typed_meanwhile_and_the_failed_text` | None |  |
| `Another client took control first; your message is back in the box` and `This session is closed` | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `classify`) | interaction: `ev-desk/tests/composer.rs` `a_refusal_for_control_puts_the_text_back_and_asks_to_take_it`, `a_closed_session_sends_nothing_and_says_so` | None | The refusal is the typed `RequestError::NotController`, never matched by its text |
| A closed session accepts no input; the line `This session is closed` takes the composer's place | [Composer: Send, steer, or queue](../ev-view/composer.md#send-steer-or-queue) | Implemented (`ev-desk/src/chrome/composer.rs` `show`, `submit`) | interaction: `ev-desk/tests/composer.rs` `a_closed_session_says_so_in_place_of_the_composer_and_sends_nothing`; data: `ev-live/tests/session.rs` `a_lost_connection_shows_at_once_and_a_reconnect_does_not_reopen_a_closed_session` | None | The draft stays with the tab |
| The composer keys are rebindable | [Commands: Message box shortcuts](../ev-view/commands.md#message-box-shortcuts) | Implemented (`ev-desk/src/shortcuts/catalog.rs`) | unit: `ev-desk/src/shortcuts/tests.rs` `the_defaults_are_the_documented_table` | None | Binding data only |

## Control of a session

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| When another client has control the footer reads "Control retained by a terminal" and the button "Take control and send" | [Composer: When another client has control](../ev-view/composer.md#when-another-client-has-control) | Implemented (`ev-desk/src/chrome/composer.rs` `who`) | interaction: `ev-desk/tests/composer.rs` `another_clients_control_asks_to_confirm_then_claims_and_sends` | None | The controller is named as the product names it (`who`) |
| Editing the draft after the takeover prompt clears it: Enter, edit, Enter asks again | [Composer: When another client has control](../ev-view/composer.md#when-another-client-has-control) | Implemented (`ev-desk/src/chrome/composer.rs` `show`) | interaction: `ev-desk/tests/composer.rs` `editing_the_draft_drops_the_takeover_confirmation` | None |  |
| Enter once asks to confirm; Enter again takes control and sends; the button takes control on the first click | [Composer: When another client has control](../ev-view/composer.md#when-another-client-has-control) | Implemented (`ev-desk/src/chrome/composer.rs` `submit`) | interaction: `ev-desk/tests/composer.rs` `another_clients_control_asks_to_confirm_then_claims_and_sends`, `the_take_control_button_claims_on_the_first_click_and_stop_claims_too` | None | The prompt names the controller (`takeover_prompt`); the data plane no longer claims for the viewer |
| The same confirmation applies to `/stop`, `/goal`, `/plan` and starting voice | [Composer: When another client has control](../ev-view/composer.md#when-another-client-has-control) | Missing | None | None | |
| Stop, approvals and answers take control on the first action and say so beside the control | [Composer: When another client has control](../ev-view/composer.md#when-another-client-has-control) | Model only (`Command::Claim`) | data: `client.rs` `a_refusal_for_control_claims_it_and_sends_the_command_once_more` | None | The notice is missing |

## Modes, model and effort

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The field's label and accent show where Enter goes: Message by default | [Composer: Modes](../ev-view/composer.md#modes) | Missing | None | None | |
| Search, Answering question and Adding a comment use their own field; the message draft stays and returns | [Composer: Modes](../ev-view/composer.md#modes) | Missing | None | None | |
| Fork, Plan, Goal and Goal paused change the label and accent | [Composer: Modes](../ev-view/composer.md#modes) | Missing | None | None | |
| The footer shows the model and effort for the next message | [Composer: Model and effort](../ev-view/composer.md#model-and-effort) | Model only (`SessionSnap.model`, `effort`) | data: `ev-live/tests/snapshot.rs` `a_subagent_child_names_its_parent_and_the_model_is_shared` | None | |
| Clicking either opens a picker; models are grouped by provider | [Composer: Model and effort](../ev-view/composer.md#model-and-effort) | Missing | None | None | |
| Effort levels are minimal, low, medium, high; the `claude` adapter offers low, medium, high | [Composer: Model and effort](../ev-view/composer.md#model-and-effort) | Missing | None | None | |
| There is no permission picker; the inspector shows the permission mode; `/new` keeps the mode | [Composer: Model and effort](../ev-view/composer.md#model-and-effort) | Missing | None | None | |
| In fork mode the pickers read "Inherited session settings" | [Composer: Model and effort](../ev-view/composer.md#model-and-effort) | Missing | None | None | |

## Attachments

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Dropping image files (png, jpg, jpeg, gif, webp, bmp, tif, tiff) attaches them; other files are skipped with "Only images can be attached" | [Composer: Attachments](../ev-view/composer.md#attachments) | Missing | None | None | The toolkit delivers dropped files (`ev-ui/tests/interaction.rs` `files_dropped_go_to_the_app_with_the_node_under_them`); no attachment row or request exists |
| Pasted images are named Screenshot 1, Screenshot 2, and so on | [Composer: Attachments](../ev-view/composer.md#attachments) | Missing | None | None | |
| An image over 2048 pixels on its longer side is scaled down and encoded to fit 8 MiB before upload | [Composer: Attachments](../ev-view/composer.md#attachments) | Missing | None | None | `ev-draw` has no image decoder yet |
| Each image is a chip: Preparing, an upload percentage, the size, or Failed with retry and remove | [Composer: Attachments](../ev-view/composer.md#attachments) | Missing | None | None | |
| A message does not send while an image uploads or has failed, and says which: `NAME is still uploading`, `NAME did not upload. Retry it or remove it.` | [Composer: Attachments](../ev-view/composer.md#attachments) | Missing | None | None | |

## Mentions in a new session

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| "Add context" or `@` opens a picker; typing filters; Up and Down move; Tab or Enter accepts; Esc dismisses | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| Actions match what you type (`@git` offers Git setup); accepting with no match does not send | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| `@project:NAME` adds the project that organizes the session | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| `@repo:OWNER/NAME#BRANCH` adds a copy of a Git repository | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| `@folder:NAME` adds a copy of a folder | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| `@dir:PATH` uses an existing directory on the selected machine in place | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| The picker offers "Copy a folder..." (local server only), "Use existing directory...", "Add repository..." when they match | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| Repository setup asks for a repository and branch; "Pin to commit" takes a 40-character hash | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| Repositories used on the machine are suggested, frequent first; one prefills its endpoint and last branch, never a pinned commit; SSH and HTTPS stay separate | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| Selected context shows below the composer; the pencil edits a repository or directory; the X removes only that selection | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| Tab and Shift-Tab traverse controls; Esc dismisses suggestions first, then closes setup, which keeps typed values | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | toolkit: `ev-ui/tests/interaction.rs` `tab_walks_focusable_nodes_in_order_and_wraps` | None | The test covers focus order only |
| `Only one project can organize a session. Remove the existing project mention first.` | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| `Only one directory can be used. Remove the existing directory mention first.` | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| `Directory sessions work in place and cannot use copied inputs or managed outputs.` | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |
| The new-session screen has no slash commands: a first message starting with `/` is sent as text | [Composer: Mentions](../ev-view/composer.md#mentions-in-a-new-session) | Missing | None | None | |

## Questions, review, draft editor, voice

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The composer becomes the answer form by itself when nothing is displaced (no text, attachments, pending send, fork draft, review comments, Plan off, no goal) | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Missing | None | None | `SessionSnap.question` carries the options |
| Otherwise the composer shows "Question waiting · Resume answering" and the feed row reads "Answer in composer" | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Missing | None | None | |
| The form shows one question at a time, "Answering question · 1 of 2" | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Missing | data: `ev-live/tests/snapshot.rs` `a_pending_question_carries_its_options` | None | The test covers the data only |
| A letter picks an option while the options have focus; a multiple-choice question keeps several; picking again removes one | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Missing | None | None | |
| Esc moves focus from the answer field to the options; a click on the field types again | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Missing | None | None | |
| Enter or "Next question" goes on; on the last question the button reads "Send answers" and Enter sends | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Model only (`Command::Answer`) | data: `ev-live/tests/firehose.rs` `a_question_waits_for_its_answer` | None | |
| Left (options focused) or "Back" returns to the previous question | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Missing | None | None | |
| "Message mode" leaves the form and returns to the draft | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Missing | None | None | |
| You can write your own answer instead of, or with, a picked option | [Composer: Questions and approvals](../ev-view/composer.md#questions-and-approvals) | Model only (`Reply`) | data: `ev-live/tests/golden.rs` (`question.txt`) | None | |
| A chip reads "2 comments · Send review"; Enter or a click sends one review and the field text becomes its summary | [Composer: Review comments](../ev-view/composer.md#review-comments) | Missing | None | None | `Submit` has no review field |
| Ctrl-G opens the draft in a larger editor under the feed; a divider resizes it | [Composer: The draft editor](../ev-view/composer.md#the-draft-editor) | Missing | None | None | The `composer.edit` binding is in the catalog |
| Cmd-Enter or "Save and Close" writes the text back to the composer | [Composer: The draft editor](../ev-view/composer.md#the-draft-editor) | Missing | None | None | |
| Cmd-W closes it; with unsaved changes it asks "Save changes before closing?" with Keep Editing, Discard Changes, Save and Close | [Composer: The draft editor](../ev-view/composer.md#the-draft-editor) | Missing | None | None | |
| `:w` saves and `:q!` discards in the draft editor | [Composer: The draft editor](../ev-view/composer.md#the-draft-editor) | Missing | None | None | |
| `/voice` starts a spoken conversation; a bar shows Connecting, Listening, Speaking, Muted or Voice stopped; you can still type | [Composer: Voice](../ev-view/composer.md#voice) | Missing | None | None | `app.voice` is in the catalog, unbound |
| The microphone is the one on the server's machine; a macOS denial points to System Settings > Privacy & Security > Microphone | [Composer: Voice](../ev-view/composer.md#voice) | Missing | None | None | |
