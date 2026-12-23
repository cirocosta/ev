# HTTP API: interval schedules

See the [route reference](http-api-routes.md) for authentication and error conventions. Schedules run on the owner server and target the standing assistant, not a client connection.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/schedules` | client | List the stored schedules in ID order, up to 64 per page. Response: `{schedules, next_after}`, each row as [described below](#status-and-limits) without `history`. Pass `after=<next_after>` to read the next page; null means no further page. This does not create storage or advance cursors. |
| `GET /v1/schedules/{id}` | client | Read `{id, state, instruction, session, expires, interval, bound, budget, next_run, put_off, history}`. See [status and limits](#status-and-limits). Returns 404 if absent. This does not advance cursors, load sessions, or create storage. |
| `DELETE /v1/schedules/{id}` | client | Remove a schedule that is cancelled, expired or exhausted; its ID cannot be reused. Returns `{id}`, 404 if absent, or 409 while it is active or paused. |
| `POST /v1/schedules/{id}/cancel` | client | Revoke the schedule grant. Body: `{revision}`. Returns `{id}`, 404 if absent, or 409 if the revision or stored schedule changed. |
| `POST /v1/schedules/{id}/pause` | client | Pause future admissions and clear the pending occurrence. Body: `{revision}`. Returns `{id}`, 404 if absent, or 409 if the revision or stored schedule changed. Already admitted work is not cancelled. |
| `POST /v1/schedules/{id}/resume` | client | Resume an actively granted schedule, skipping elapsed paused ticks. Body: `{revision}`. Returns `{id}`, 404 if absent, or 409 if the grant is inactive or the revision or stored schedule changed. |
| `POST /v1/schedules/{id}/revise` | client | Authorize replacement of future instruction and timing. Body: observed `revision`, `first_due`, `interval`, `expires`, and `instruction`. Returns `{id, revision}`. A new edit refuses stale revisions, expired or revoked grants, exhausted budgets, or unresolved bindings. An identical retry of the latest edit recovers the receipt without renewing revoked consent. Admitted turns, history, budget, and pause state are unchanged. |
| `POST /v1/schedules` | client | Create a granted interval schedule. Body: `id`, observed assistant `session` and `incarnation`, `first_due`, `interval`, `revision`, `instruction`, and `expires`. Returns `{id}`, 400 for terms outside the [limits](#status-and-limits), or 409 when 32 schedules are already active. For a schedule that has not been deleted, an exact retry returns the same receipt even if the schedule or assistant has since changed; reusing an ID with a different creation payload or a deleted ID returns 409. A changed assistant target on a new creation returns 409. The server starts the schedule worker. |

## Status and limits

Times are UTC epoch seconds. `interval` is `{interval, next_due, pending, revision, paused}`; send its `revision` with pause, resume, cancel, and revise. `state` is `active`, `paused`, `cancelled`, `expired`, `exhausted`, or `unreadable`. `instruction`, `session`, and `expires` are what was last consented to; a cancel keeps them for reading. `next_run` is the next eligible occurrence, not a promise of admission. It is null when there is no eligible next run, including when a schedule is paused, cancelled, or exhausted. `bound` indicates an occurrence is in flight. A record that cannot be read is listed as `{id, state, error}` and does not fail the list.

A run is admitted only when the assistant is idle, and missed occurrences coalesce instead of queueing behind human work. A viewer holding control of the session does not hold a run back. `put_off` is `{at, reason}` for the last attempt that did not run, or null once one runs or while the schedule is not active. It is kept in memory: after a restart the next attempt finds the reason again. Repeated failures are retried less often, up to once a minute.

The assistant's model receives each run under a header naming the schedule and saying the person is not speaking now. The journaled input keeps the bare instruction.

Creating or revising a schedule needs an interval of at least 60 seconds and an expiry at most 366 days away. The first run must be due before the expiry. At most 32 schedules can be active, paused ones included. New schedules stop at expiry or 256 admitted runs, whichever comes first. Admissions count even if the turn fails or needs approval. `history` contains up to 32 recent admissions with separate journal-derived delivery and turn outcomes. A missing or replaced journal is unknown, and delivery alone is not completion.

Session shells carry no marker that says a model is running them, so the server cannot tell a `create` or `revise` made by a run from one made by the person.
