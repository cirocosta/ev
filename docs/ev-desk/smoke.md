# Smoke test and state round trip

Two scripts check the viewer the way a branch tester uses it. Both run on
a scratch server and state under `/tmp`, removed at exit, and never touch
your server, state or install. They need macOS, Accessibility (Cmd-Q goes
through System Events) and Screen Recording (windows are captured by
window id).

## The core loop: `scripts/desk-smoke.sh`

```sh
scripts/desk-smoke.sh            # builds ev and ev-view, writes target/desk-smoke/*.png
scripts/desk-smoke.sh --skip-build --out DIR
```

| Step | What it checks |
| --- | --- |
| 1 | A real `ev serve` of this checkout answers on a scratch socket, with two recorded sessions. |
| 2 | `ev view` starts the viewer; its window exists (found by process, captured by window id). |
| 3 | `ev view open ID` hands the request to the running viewer (no second viewer) and the tab is recorded. |
| 4 | `ev view DIR` creates a session in a scratch directory, prints it, and the viewer opens its tab. |
| 5 | `ev view sessions` lists both sessions and exits. |
| 6 | Cmd-Q quits; `ev view` again restores the same tabs. |

Sending a message needs a model provider, so these steps are covered by the
window tests against the fake server instead:

| Step | Test |
| --- | --- |
| Send and retry | [composer.rs](../../crates/ev-desk/tests/desk/composer.rs): `enter_sends_the_message_with_a_fresh_input_id_and_the_field_clears_when_it_is_accepted`, `a_failed_send_keeps_the_draft_says_why_and_the_retry_reuses_the_input_id` |
| Steer, queue, stop | [composer.rs](../../crates/ev-desk/tests/desk/composer.rs): `enter_steers_cmd_enter_queues_and_escape_stops_a_running_turn` |
| Fixed composer keys | [commands.rs](../../crates/ev-desk/tests/desk/commands.rs): `retired_composer_overrides_cannot_disable_send_queue_newline_or_stop` |
| Approve, deny | [composer.rs](../../crates/ev-desk/tests/desk/composer.rs): `approve_and_deny_send_the_decision` |
| Answer a question | [composer.rs](../../crates/ev-desk/tests/desk/composer.rs): `a_question_is_answered_through_its_second_query_and_submitted_with_the_last_button` |

## State round trip: `scripts/desk-state-roundtrip.sh`

The current viewer runs twice on one scratch `EV_STATE`. The first run
opens two sessions and leaves a draft. The second restores them and opens
a third session. The check verifies the saved session tabs and draft text
survived and that an unrelated placement file was not touched. Use
`--keep` to inspect the scratch records and captures. The script is macOS-only
and needs Accessibility and Screen Recording.
