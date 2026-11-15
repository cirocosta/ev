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
| Send | `tests/composer.rs` `enter_sends_the_message_with_a_fresh_input_id_and_the_field_clears_when_it_is_accepted`, `a_failed_send_keeps_the_draft_says_why_and_the_retry_reuses_the_input_id` |
| Steer, queue | `tests/composer.rs` `a_running_turn_shows_stop_and_enter_steers_and_cmd_enter_queues` |
| Stop | `tests/composer.rs` `escape_stops_a_running_turn_and_otherwise_returns_to_the_feed`; `tests/commands.rs` `a_changed_stop_key_stops_the_turn_and_esc_only_leaves_the_box` |
| Approve, deny | `tests/composer.rs` `approve_and_deny_send_the_decision`; `tests/desk.rs` `the_approve_button_sends_a_decide_request_and_the_approval_goes`; `tests/approval.rs` `a_click_on_deny_sends_a_denial_once` |
| Answer a question | `tests/composer.rs` `a_question_is_answered_through_its_second_query_and_submitted_with_the_last_button` |

## State round trip: `scripts/desk-state-roundtrip.sh`

The old viewer (the pinned commit in `docs/ev-desk/reference`), the new
viewer and the old viewer again run on one `EV_STATE`. The script
snapshots every `view-*` file after each run, compares them as JSON, and
fails when the new viewer drops or alters what the old one wrote, loses a
tab or the draft, or when the old viewer prints an error.

| File in `$EV_STATE` | New viewer | Verdict |
| --- | --- | --- |
| `view-workbench/workbench.json` (tabs, columns, drafts, `surfaces`) | reads and writes the old envelope; keeps `surfaces` and unknown fields; adds a `sessions` key of its own | Shared. The old viewer drops `sessions` when it rewrites the file, so the new viewer's folds and scroll anchors are lost after a run of the old one. |
| `view-layout.json` | reads and writes the old fields, keeps unknown ones; writes it at start | Shared. |
| `view-seen.json` | reads and writes; timestamps are written in UTC with `Z` | Shared; the old reader parses them. |
| `view-shortcuts.json` | reads only; a bad file keeps the defaults | Shared, never written. |
| `view-placement.json`, `view-reviews/`, `view-fork-intents/` | no code reads or writes them yet | Untouched. |
| `view-workbench/lease`, `recovery/` | not used | Untouched. |
| `logs/view.log` | appends panics, rotates at 1 MiB | Shared. |

The new viewer's instance lock and socket (`viewer-KEY.lock`) differ from
the old viewer's (`viewer-instances/`), so the two can run on one state at
once, and then the last writer of `workbench.json` wins. Quit one first.
