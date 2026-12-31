# Inspect a scheduled turn

A timer runs once. A ticker repeats. Each run can start a model turn
with the session's tools and working directory. The server keeps the
schedule across restarts. Check which server you are using before
changing anything.

The examples below only read state. They need a running server and
`jq`. Add `--remote NAME` to each command for a saved remote.

## List the schedules

```sh
ev schedules list
ev schedules list --kind timer
```

The first command reads up to 64 records in ID order. A row with
`state` set to `unreadable` has an `error` and no reliable owner.
Use the unfiltered list to find those rows. The server must be
able to read a record before it can show, cancel or delete it.

The CLI filters by kind **after** reading a page. Keep going until
`next_after` is null, even if the current page is empty. This lists
every ticker without printing its instructions.

```sh
ev_tickers() {
    set -- --kind ticker
    while :; do
        page=$(ev schedules list "$@") || return 1
        printf '%s\n' "$page" |
            jq -r '.schedules[] | [.id, .state, .session, .next_run] | @tsv' ||
            return 1
        after=$(printf '%s\n' "$page" | jq -r '.next_after // empty') ||
            return 1
        [ -n "$after" ] || break
        set -- --kind ticker --after "$after"
    done
}
ev_tickers
```

`next_run` is the next eligible time in Unix seconds. A past value
can mean the session is busy. A null value means no run is due or
planned.

## Find the session

Use full IDs with `ev schedules`. Set `sid` to an open session's ID
from `ev sessions --json`. The incarnation identifies this particular
lifetime of the session.

```sh
ev schedules target "$sid"
ev schedules list --session "$sid"
```

A session filter returns all its schedules with recent history.
That output can include private instructions. For the default
[assistant](assistants.md#follow-a-chapter), `ev schedules target`
without an argument reads the open chapter. It fails if there is
none. Schedules can follow this assistant across chapter changes.
Named assistants cannot own schedules. Archiving a project session
ends its schedules.

## Diagnose a missed run

Set `id` to the **schedule** ID in the first column. Read `state`
and the latest reason before assuming the instruction ran.

```sh
ev schedules show "$id" |
    jq '{state, next_run, budget, bound, put_off, error,
         revision:.interval.revision}'
```

* `put_off.reason` records a failed or deferred attempt. Check
  `put_off.at`. The reason can outlive a missed tick and disappears
  on restart. A busy session must become idle. A due timer stays
  due until it runs or expires. When a ticker misses several ticks,
  only the latest remains due.
* `paused` skips ticks until the ticker resumes. `cancelled` revokes
  future runs. Check `error` for an archived or deleted session.
  `expired` means the time limit passed. A ticker stops
  at `exhausted` after 256 admissions.
* A timer reaches `done` when the server admits the input. Check
  delivery and the turn's outcome separately.

```sh
ev schedules show "$id" |
    jq -r '.history[] |
        [.run.occurrence.due, .run.session, .run.input_id,
         .observation.delivery, (.observation.turn // "-"),
         (.observation.outcome.status // "-")] |
        @tsv'
```

The [server](../crates/ev-session/src/interval_history.rs) checks
up to 32 recent admissions against the session journals. The oldest
appears first. `queued`, `delivered` and `discarded` describe the
input. `unknown` means
the server could not verify delivery. A dash in the last column
means there is no recorded turn result in this reply. Check
`.observation.needs_attention` for a blocking question. Use the
session and input IDs from that row to
[trace the send](scripting.md#find-the-turn-that-took-an-input).

## Change future runs

Run `ev help schedules` for the full syntax. A schedule can run
unattended and incur model charges. Check the instruction and target
on the selected server.

| Action | Rule |
| --- | --- |
| Create | Give `--first-due` in whole Unix seconds or RFC 3339 with a time zone and no fractional seconds. Choose a time before expiry. |
| Retry a lost create reply | Supply `--id` and `--incarnation` on the first request. Repeat the same values and instruction. A new ID can create a second schedule. |
| Set the lifetime | A timer defaults to one week after the due time. A ticker needs `--every` of at least 60 seconds and an explicit `--expires`. Expiry must be within 366 days of the request. |
| Revise | Wait for `bound` to clear. Supply `.interval.revision` as `--revision`, a current or future `--first-due`, `--expires` and `--instruction`. Keep the same kind. Read the schedule again after a conflict. |
| Pause or resume | Pass the observed revision. Only tickers support these actions. Ticks missed while paused do not run later. |
| Cancel | Pass the observed revision. A turn already admitted can still run. |
| Delete | Cancel an active or paused schedule first. Deleting removes the instruction and run history. The ID stays reserved. |

The [server](../crates/ev-server/src/schedules.rs) allows up to
32 active and paused schedules in total. The [store](../crates/ev-store/src/interval.rs)
keeps the revision and run budget across restarts.

## Watch submitted GitHub reviews

You can have the server queue one notification for each new review on
one PR. Each input can start a model turn and incur charges, even if you
disconnect. It waits behind the active turn and leaves control with the
current client. The PR, state and review link are external data. They
give no permission to act. The notification omits the reviewer's text.

Choose an open session on the same [server](http-api.md#check-the-server)
as the [GitHub connection](github.md). Set `sid` to its full ID and check
the incarnation with `ev schedules target "$sid"`. Set `life` to that
incarnation. Replace `owner/repo` and `123` before running this example.

```sh
socket=${EV_STATE:-"$HOME/.local/state/ev"}/ev.sock
watches=http://localhost/v1/review-watches
review_api() {
    curl --silent --show-error --fail-with-body --unix-socket "$socket" \
        -H "X-Ev-Client: review-watch-$$" -H 'Content-Type: application/json' "$@"
}
id=$(openssl rand -hex 16)
body=$(jq -nc --arg id "$id" --arg sid "$sid" --arg life "$life" '{
    id:$id, session:$sid, incarnation:$life, event:"review_submitted",
    repository:"owner/repo", number:123
}')
review_api --data "$body" "$watches"
review_api "$watches" | jq .watches
```

Retry a lost registration response with the **same** `body`. The ID stays
reserved after cancellation. Registration pins GitHub's pull request ID
and records submitted reviews on all pages as the baseline. Reusing a
repository name and PR number cannot redirect the watch. A pending draft
can trigger a notification later. Pushes, comments on the PR and edits to
an existing review do not trigger one. The foreground `watch_pull_request`
tool still waits only within its call.

The server polls about once a minute. It accepts up to 16 active watches
and reads up to 10 pages of 100 reviews per PR. It reports an error for
an incomplete list and retries without changing the baseline. It takes
up to 32 new reviews per pass and catches up on later passes. Errors
back off up to 15 minutes. GitHub can request a longer wait. Check
`next_attempt` (Unix seconds), `error`, `pending` and `last_input`.
Pending reviews await queue admission. Once admitted, an input follows
normal queue rules, including discard on interrupted session recovery.

Cancel the watch with its ID. If a queue write failed, cancellation first
settles that write. If storage still fails, retry cancellation once storage
recovers. Archiving or replacing the destination also ends the watch.
A watch never follows an assistant to a new chapter.

```sh
review_api --request POST "$watches/$id/cancel"
```

[Schedule API](http-api-routes.md#schedules) | [Documentation](README.md)
