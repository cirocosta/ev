# Streaming and retry contract

ev streams one JSON value per line using `application/x-ndjson`. Read incrementally
and retain incomplete frames across network reads. HTTP chunks and socket reads are
not frame boundaries. Ordinary streams send periodic keepalives on a 15-second ticker;
project provisioning uses its own five-second heartbeat.

## Session events

`GET /v1/sessions/{id}/events?after=N` requires `X-Ev-Client`. The server sends
persisted events after sequence `N`, then a `live` frame describing current live
state, then subsequent persisted events and live frames. Omit `after` to replay
from zero. An unavailable cursor returns HTTP 409 with code `cursor`; refresh or
replay as appropriate for the caller's stored state.

Persisted events have consecutive positive `seq` values. Frames without a
persisted sequence, including live progress, control changes, and keepalives, do
not advance the cursor. Live progress can be lost during a disconnect. Replaying
the persisted log reconstructs session state through the single event fold.

Process each persisted event, then retain its sequence as the caller's checkpoint.
Reconnect using that checkpoint. Preserve `uint64` values without rounding; a
JavaScript `Number` cannot represent every possible cursor.

`claim=1` takes session control when a subscription starts. Request it only when
the client intends to control the session. The Go SDK retains the initial claim
request until it receives the first `live` frame, then clears it for subsequent
reconnections so it does not take control back from another client.

The Go SDK's `Follow` method:

- reconnects after transient stream failures using the last decoded persisted
  sequence, with backoff from 200 milliseconds to five seconds;
- resets backoff when a frame arrives and checks persisted sequence continuity;
- hides ping frames from the event callback;
- treats 45 seconds without any decoded frame as a lost connection;
- stops when its context ends, the server refuses a subscription, or the event
  callback returns an error.

The callback runs synchronously while decoding. Keep a caller-owned checkpoint
when work must resume after a callback error or process restart. An in-memory SDK
cursor is not an acknowledgement transaction for an external side effect.

## Other streams

| Endpoint | Frames and reconnect behavior |
|---|---|
| `POST /v1/project-sessions` | `progress` and `heartbeat`, followed by terminal `result` or `error`. There is no replay cursor. |
| `GET /v1/memory/watch?after=N` | Stored project/machine fact versions after the cursor, then new versions; a zero version marks the replay boundary and keeps the stream alive. Session facts use session events instead. |
| `GET /v1/notifications/events` | A complete `snapshot`, then versioned changes and pings. Reconnect to obtain a new snapshot. |
| `GET /v1/voice/events` | Local-only state, level, transcript, request, and ping frames. A new subscription starts with current state; it does not replay audio. |

Project streams require complete newline-terminated frames and bound each frame
to 256 KiB. The Go SDK uses a ten-minute overall provisioning timeout and a
20-second idle timeout. A dropped stream can leave an ambiguous outcome. Retry the
identical project request with the same ID and pinned target; changing the request
while reusing the ID is a conflict. Cancellation belongs to the current attempt;
a disconnected client cannot infer that no durable work was recorded.

Memory listings include an epoch and sequence. Refresh the listing when its epoch
changes instead of treating an old cursor as belonging to the new store. Keep the
memory cursor separate from session and notification sequences.

## Mutation retries

Use the same input ID when retrying a session submission after an ambiguous
transport failure. The server recognizes accepted input IDs. Question answers and
approval decisions also retain their existing first-answer behavior. The Go SDK
retries `Submit`, `Answer`, and `Decide` with their original request values.

Other operations have their own semantics. Forks preserve the target ID and source
boundary. Project creation preserves the full request identity. SSH operation IDs
cannot be reused, so inspect the accepted operation after an ambiguous response.
File saves use the displayed version token and refuse stale edits. Provider changes
use the displayed configuration revision. Do not apply a general retry policy to
all POST requests.

These guarantees do not make arbitrary external side effects exactly once. Match
retry decisions to the operation, retain caller checkpoints where needed, and use
server error codes to distinguish refusal from transport failure.
