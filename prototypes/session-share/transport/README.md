# EV guest web: localhost transport lab

A dependency-free Node 24 fixture for synthetic content only. It does **not** read
EV state, implement guest auth, create public links, or serve the production app.
The listener is always on 127.0.0.1 with a kernel-assigned port. The HTTP surface
has no mutation, broad EV proxy, or CORS headers. Do not tunnel this fixture.

```sh
node --test prototypes/session-share/transport/server.test.mjs
node prototypes/session-share/transport/server.mjs
```

The standalone command logs the snapshot URL and appends a synthetic row every
two seconds. The test harness can use `createFixture().append(text)` and
`.end(reason)` in process; neither can be reached over HTTP.

If the sibling `contract/` directory is available, also run:

```sh
node --test prototypes/session-share/transport/shared-contract.test.mjs
```

That test sends actual HTTP body bytes through its strict TypeScript codec and
shared reducer, including replay, pagination, reconnect and ended clearing.

## Local contract

All paths below are relative to the same origin and begin at
`/share/v1/sessions/demo`. Each fixture instance has a different generation.

| GET suffix | Result |
| --- | --- |
| `/snapshot` | Version 1 bounded tail, decimal-string cursor, generation and optional history token. |
| `/events?generation=…&after=…` | SSE: replay strictly after the supplied applied cursor, fresh empty `active` baseline and `caught_up` at the captured cut, then later frames. Comment heartbeat while idle. |
| `/history?generation=…&at=…&before=…` | Older immutable rows from the same snapshot cut, plus optional next token. |

SSE uses default `message` records with JSON `data:`. Only durable deltas get an
`id:` line. The server intentionally ignores automatic `Last-Event-ID`: the
client reconnects with the **reducer-applied** cursor after interrupted reads,
not the cursor acknowledged by the transport parser. Fetch with a streaming
decoder or recreate EventSource with the new explicit URL rather than
auto-reconnecting to the original URL. A 409 `{"error":"resnapshot"}` means
discard the stale cursor or page and bootstrap again.

Replay holds encoded deltas in a shared bounded ring and replays each view by a
cursor, not a private queue. A view stops on `write() === false` until its own
`drain`. If the retained prefix advances past it, only that view is disconnected.
Cursor and ring are fixture-local and in-memory, not host persistence. A healthy
connected view receives `ended` and closes; a blocked one is disconnected and
gets only `ended` when it reconnects. The fixture drops retained test contents
on ending; already delivered bytes cannot be taken back.

The deterministic slow-view test gates three downstream writers independently
while two fast views continue. A separate loopback test provokes a real Node
HTTP writable high-water mark and checks ordered draining. These tests do not
measure browser responsiveness, proxy/CDN buffering or a production EV server.
A same-origin UI adapter and real host authorization remain outside this lab.
