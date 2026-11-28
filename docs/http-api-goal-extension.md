# Extending a Goal over HTTP

Check the executing owner's `GET /v1/info` for `goal-extend-v1` before
using these operations. The capability describes route support, even if
the default provider cannot run Goals. If it is absent, keep the user's
draft and offer an upgrade. Do not fall back to edit followed by resume.

## Read eligibility

`GET /v1/sessions/{id}/goal/extension` (client access) returns an uncached
snapshot from the owner. For example:

```json
{"goal_id":"0123456789abcdef0123456789abcdef","revision":41,"objective":"Run tests","turn_limit":8,"turns_used":8,"min_additional_turns":1,"max_additional_turns":92}
```

An ineligible response has `reason` in place of the range. If the Goal
is absent or cleared, the body contains only `reason: "goal_extend_no_goal"`.
Keep the Goal ID and revision from the snapshot the user reviewed. The
revision names the last Goal change, not the session stream cursor.
Eligibility is not a reservation; the owner checks it again on mutation.

## Extend and continue

Send one command to `POST /v1/sessions/{id}/commands`:

```json
{"type":"goal.extend","goal_id":"0123456789abcdef0123456789abcdef","revision":41,"additional_turns":4,"operation_id":"abcdef0123456789abcdef0123456789"}
```

Choose a fresh 32-character lowercase hexadecimal `operation_id`; it also
names the continuation input in this session. The additional turns must be
a positive unsigned 32-bit integer. The owner computes the new total under
its lock. The limit must leave at least one turn available and cannot exceed
100. Raising 8 to 12 leaves four turns now if eight were used; every later
milestone window starts at 12. The command doesn't reset usage, change the
objective, or change the token ceiling. It checks session control but doesn't
claim it. A new command requires a turn-exhausted Goal, Plan mode off, a
provider that supports Goals, and no running or queued work or undelivered
non-paused delegation work.

Success returns the exact admission sequence, including on replay:

```json
{"seq":42,"goal_extension":{"operation_id":"abcdef0123456789abcdef0123456789","goal_id":"0123456789abcdef0123456789abcdef","turn_limit":12}}
```

The sequence names one `input` event (`mode: "queue"`, `from: "goal"`). Its
`goal_extension` metadata carries `goal_id`, the expected `revision`,
`additional_turns`, and the accepted `turn_limit`. The record changes the
Goal and admits the continuation together. After a lost reply, resend the
same four fields, including the original ID and revision. A matching receipt
returns before rechecking the current Goal or controller and queues nothing
again. A receipt proves admission, not execution. Normal restart recovery
may discard an unstarted input and pause the Goal; retry doesn't resume it.
Downgrading an owner after writing the extension record is not supported.

## Typed refusals

State conflicts return `409`, `code: "conflict"`, and a `reason` below, with
no Goal change, new input, or control transfer. Malformed commands return
`400`. Ordinary session admission errors still apply. Branch on the reason,
not on the display text in `error`.

| Reason | Meaning |
| --- | --- |
| `goal_extend_stale` | The expected Goal or revision no longer stands. |
| `goal_extend_token_ceiling` | Tokens stopped this Goal, or its token ceiling is exhausted. Tokens take priority if both limits were reached. |
| `goal_extend_max_budget` | No increase can leave a turn available within the cap. |
| `goal_extend_busy` | Wait for session work to settle. |
| `goal_extend_not_turn_limited` | The Goal isn't stopped for lack of turns. |
| `goal_extend_plan_mode` | Plan mode is on. |
| `goal_extend_unsupported_provider` | The session provider doesn't support Goal execution. |
| `goal_extend_operation_reused` | The ID names another input or the extension payload differs from the original. |
| `goal_extend_turns_out_of_range` | The requested increase falls outside the allowed range. |
| `goal_extend_no_goal` | Eligibility preview only: there is no current Goal. |
