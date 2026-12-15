# Session pages and input recovery

These routes extend the [HTTP API](http-api.md). Discover support in
`GET /v1/info`. `session-page-v1` advertises bounded session pages and
`session-inputs-v1` advertises input lookup and guarded commands. Older
servers may reject new fields or routes.

## Page sessions

`GET /v1/session-page` returns session entries in descending update time,
then ascending full ID. Each page holds at most 2 MiB and the requested
number of rows. A single row too large for a page returns `500` with reason
`session_page_row_too_large`.

| Parameter | Meaning |
| --- | --- |
| `limit` | Maximum rows, 1 through 100. The default is 50. The byte limit can make a page smaller. |
| `status` | Optional comma-separated statuses from the [session entry](http-api.md#the-session-entry). |
| `top_level` | `true` excludes child sessions. `false` or omitted includes them. |
| `cursor` | Opaque `next_cursor` from the preceding page. Omit on the first request. |

Unknown, repeated, or invalid parameters return `400`. This request lists up to
50 idle top-level sessions.

```sh
curl --unix-socket "$sock" -H 'X-Ev-Client: my-script' \
  'http://localhost/v1/session-page?limit=50&status=idle&top_level=true'
```

The response is `{"sessions":[...],"next_cursor":"..."}`. The last page
omits `next_cursor`. Pass the cursor with the same filters and limit. It
tracks the content generation of the full decorated listing. An unchanged
cache refresh keeps it valid. A change to a row outside the filter can still
invalidate it. On `409` with reason `session_page_changed`, discard the
partial traversal. Rust `session_listing` restarts once and reports a further
conflict. A traversal may also return a valid prefix before encountering
an oversized row. Mark that listing as incomplete. The
Rust `session_listing` exposes that prefix and error together. Its strict
`list_with_recent_hint` returns an error instead.

For `ev sessions --last N` without text search, requests for 1 to 100 rows
require the page route. Upgrade an older server if the route is unavailable.
The client keeps using `GET /v1/sessions` for conditional polling, text search,
larger limits, and full listings. Its filters are hints, so callers reapply
them locally.

## Recover input

Before sending, keep the exact request, including attachment refs, and pin the
owner, route, session ID, input ID, and session incarnation. Record the
[journal lineage](http-api.md#event-streams) when known. Check API 9 and
`session-inputs-v1` on the selected owner before guarded setup or submission.
If either check fails, update the ev server before sending.
For a journal without an incarnation, read or export it and start a new session
before sending. Set `expected_incarnation` to the session entry's nonempty
`incarnation` on `control.claim`, `settings.change`, `planning.set`, and input.
This protects each step if another session takes the same ID. Send each of
these commands in order to `/v1/sessions/{id}/commands`.

```json
{"type":"control.claim","expected_incarnation":"incarnation-from-session-entry"}
{"type":"settings.change","model":"chosen-model","expected_incarnation":"incarnation-from-session-entry"}
{"type":"input.submit","id":"0123456789abcdef0123456789abcdef","mode":"queue","text":"Inspect the test failure","expected_incarnation":"incarnation-from-session-entry"}
```

For `input.submit`, the guard is top-level. For `input.submit_plan`, put it
inside `input`. A mismatch, including a missing incarnation, returns `409`
with code `conflict` and reason `input_incarnation_mismatch` for input, or
`session_incarnation_mismatch` for the three setup commands. An empty or null
guard is invalid. The guard is not recorded as input. The lower-level wire API
accepts an omitted guard, which leaves the request unfenced. Modern clients
require the capability and a nonempty incarnation.

Incarnation identifies a session creation and survives restart. Lineage
identifies a journal history and can change on repair or restart. Plan input
also freezes the `lineage` returned by `planning.set`, including on retry. Do
not substitute a new lineage after an uncertain submit. See the
[Plan mode example](http-api-plan.md).

Here the server accepted the input at sequence 10 and sampled the journal
at sequence 12.

```json
{"seq":12,"input":{"id":"0123456789abcdef0123456789abcdef","seq":10},"lineage":"journal-lineage"}
```

`input.seq` is the accepting input record's sequence, unchanged on an exact
retry. The top-level `seq` remains the sampled high-water mark and may be
later. A nonblank accepted input on a capable server returns the receipt and
lineage. Do not advance an event cursor from either response sequence. A valid
blank non-compaction input without attachments is a successful no-op with no input
record or receipt. Attachment-only and compaction requests are not blank.

After an uncertain response, query the original owner with the input ID.

```sh
curl --unix-socket "$sock" -H 'X-Ev-Client: my-script' \
  "http://localhost/v1/sessions/$id/inputs/$input"
```

The response has `id`, the accepting `seq`, `lineage`, `incarnation` (null
for a legacy journal), and `status`. It contains no input text. An unknown
input returns `404`. A lookup of a different journal cannot establish whether
the original accepted an input. Resolution fields identify the durable record
that removed the input from the queue.

| Status | Meaning |
| --- | --- |
| `queued` | The accepted input still waits. |
| `delivered` | A message took the input. `resolved_seq` names that record and `turn` names its turn when known. |
| `discarded` | A discard removed the input. `resolved_seq` names that record. |
| `consumed` | A local shell or compaction consumed the input. `resolved_seq` names the discard recording that consumption. |

Check the returned ID and incarnation against the selected session, and compare
the lineage when one was pinned. A receipt or status proves admission. Delivery
or consumption does not prove successful completion. Follow the appropriate turn
to `turn.end` for its outcome. An exact retry uses the frozen request and same
input ID, owner, route, session, and incarnation. A Plan submit also requires
the original lineage. Do not substitute a new identity or lineage to recover
an uncertain attempt.

An `input_id_conflict` means this ID belongs to different content or a
different command. A lookup of that ID cannot establish acceptance of your
request. Keep the same ID and owner while resolving an uncertain send. A
`404` means the journal currently lacks the ID. An in-flight request could
still reach the owner.

The Rust `Client::submit_with_outcome` and async `Transport` equivalent report
whether admission is uncertain. They retry a transient failure only with an
incarnation or Plan lineage fence, using the same request and ID. The lower-level
`submit` retains its explicitly unfenced retry behavior. Swift's `EvClient.input`
returns `SessionInput`, and `sessionPage` returns `SessionPage`. Callers check
capabilities and retain the original identity. The desktop and iOS clients keep
uncertain sends for reconciliation.
