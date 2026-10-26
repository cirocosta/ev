# HTTP API

Use the API to build a client that creates sessions, submits work, and follows
results. The Rust client and the desktop viewer use this same API. Start with
[installation](install.md) and [configuration](configuration.md) if no server is
running. For interactive use, see [sessions](sessions.md).

## Connect and identify the client

The private Unix socket is `$EV_STATE/ev.sock`. Its mode is `0600`; access to the
server account's socket grants local API access without a bearer token. Find the
default state path in [configuration](configuration.md). With a scratch server
whose `EV_STATE` is `/tmp/ev-api`, check it with:

```sh
curl --unix-socket /tmp/ev-api/ev.sock http://localhost/v1/info
```

`GET /v1/info` returns `api`, `build`, `capabilities`, and effective defaults.
The current API version is `7`. Check the version; the `/v1` path alone does not
establish compatibility. Every server with this version serves every route below.
`capabilities` lists only features that depend on configuration: `goals` appears
when the server has a `decisions` provider with a key.

The optional `host.disk` reports `{path, total, available}` for the filesystem
containing the server's state directory (`EV_STATE`), not every mounted disk.
`path` identifies the state directory; capacities are bytes, and `available`
excludes space reserved from the server account. Samples share the host health
cache (up to 500 ms old). Failed or inconsistent disk samples omit `disk` rather
than reporting zero capacity. Older servers also omit it.

`service_providers` lists configured provider IDs, adapters, models, capabilities,
`auth_configured`, `auth_source`, and a nonsecret `problem` when applicable.
Readiness uses local configuration and credential metadata only: discovery does
not refresh tokens, contact providers, or make paid calls, and returns no keys or
tokens. It does not prove credentials are valid or a service is reachable. Claude's
external CLI login is not probed: `auth_source: "cli"` with `auth_configured: false`
means externally managed/unknown, not a verified missing login.

Send a stable, distinct `X-Ev-Client` value for each client. Session routes,
session listing, and session creation require this header. It identifies who
controls a session; it is separate from transport authentication. Send JSON
request bodies with `Content-Type: application/json`. Core session requests reject
unknown top-level JSON fields.

An explicit `ev serve --listen 127.0.0.1:7448` listener uses plain HTTP and
requires `Authorization: Bearer TOKEN`. The listen address must be a numeric IP
address and port. The server creates `$EV_STATE/server-token` unless
an explicit token is configured. Keep the token private and use a trusted network
or protected tunnel. Tailscale admission can authenticate a device belonging to
the server's owner. Network requests with a nonempty `Origin` header are refused.

Authentication does not grant every local operation over the network. Operations
such as server shutdown, credential changes, and voice attachment control require
the executing machine's private socket. Read [remote machines](remote.md) for
Tailscale and SSH trust boundaries. Paths and tools refer to the executing server's
filesystem and account.

## Workspace file baselines

Workspace and skill GET file responses optionally include `git_head`, the exact
UTF-8 HEAD blob. An empty string means untracked or unborn; omission means
unavailable, non-repository, binary, over 1 MiB, or unsupported tree entry. Save
requests ignore `git_head`. The editor refreshes baselines on load, save, and live
turn completion while preserving an unsaved draft.

## Provider metrics

`GET /v1/provider-metrics?window=15m|1h` (default `15m`) uses the same
transport authentication as `/v1/info`.
The blocking Rust client exposes `Client::provider_metrics(window)` and shared
`ev_protocol::provider_metrics` types. Fetch outside UI rendering.

The snapshot includes `started_at`, `window_seconds`, `bucket_seconds: 60`,
`coverage: "native-provider-calls"`, `dropped_series_calls`, and `rows` grouped
by `provider`, `model`, and `effort`. Each row reports `calls`, `errors`,
`cancelled`, `in_flight`, successful-response `retries`, `p50_ms`, `p95_ms`,
`p99_ms`, and minute `buckets` (`start`, counts, and nullable `p50_ms`).
Calls are logical native complete/compact operations, including retry waits,
not physical HTTP attempts. Constructors and unsupported compaction are excluded.
Claude Code's external runtime is not instrumented; no native latency is inferred.

Calls include successful, failed, and cancelled completions; cancellation is not
an error. Durations measure successful logical calls only. Percentiles are
approximate fixed histogram upper bounds (10 ms through two hours, with an overflow
bucket), not exact samples. Overflow estimates are null, not finite latencies.
p95 needs 20 successes and p99 needs 100; absent samples are null, including
empty-minute latency gaps. Snapshot and buckets include
`observed_seconds`: divide counts by this actual exposure for rates, not the
requested window. Zero exposure means unobserved, not zero activity. This handles
startup and partial minutes. Windows contain the current partial minute and
preceding 14 or 59 minutes; elapsed time uses a monotonic clock anchored at startup.

Telemetry resets on server restart and never reads journals. It retains at most
128 series and 60 minute buckets per series; new series beyond the cap are
counted in `dropped_series_calls` until capacity expires. Labels are bounded to
96 ASCII identifier characters; invalid labels become `other`. No requests,
prompts, session IDs, error messages, credentials, or endpoint URLs are retained.

## Use the Rust client

`ev-client` exposes the blocking `Client`, `Endpoint`, session operations, and
stream helpers. `ev-protocol` defines shared wire types. Use checkout dependencies;
the workspace packages are configured with `publish = false`.

Replace `/path/to/ev` with the absolute checkout path in your application's
`Cargo.toml`:

```toml
[dependencies]
ev-client = { path = "/path/to/ev/crates/ev-client" }
```

This complete read-only example connects to an existing local server:

```rust
use ev_client::{Client, Endpoint, default_socket, new_client_id};

fn main() -> Result<(), ev_client::Error> {
    let client = Client::new(Endpoint::Socket(default_socket()), new_client_id());
    let info = client.info()?;
    println!("API {}", info.api);
    for session in client.list()? {
        println!("{} {}", session.id, session.title);
    }
    Ok(())
}
```

The library does not start a server. Run blocking calls outside UI loops and async
executor threads, using a worker or a blocking pool. For an explicit HTTP or HTTPS
origin, use `Client::remote(url, bearer_token, client_id)`. The remote transport
refuses redirects. Keep the same client identity while claiming and controlling
a session.

Read the public [client exports](../crates/ev-client/src/lib.rs) and
[protocol exports](../crates/ev-protocol/src/lib.rs), or generate API documentation
from the repository root:

```sh
cargo doc -p ev-client -p ev-protocol --no-deps
```

## Create and control a session

All paths in this table start with `/v1`. Replace `{id}` with a full session ID.
Session IDs and input IDs contain exactly 32 lowercase hexadecimal characters.
The Rust client provides `new_input_id()` for these request identities.

| Method and path | Request or result |
| --- | --- |
| `GET /info` | API version, build, capabilities, and defaults. |
| `GET /compute` | Local socket only: `{"pools":[...]}`, each pool's settings, status, and open sessions; `refresh=1` checks again. See [pod clusters](pod-clusters.md#list-pools). |
| `GET /models` | Available providers, models, and reasoning efforts. Each provider may supply its own `efforts`; fall back to top-level `efforts` when absent. |
| `GET /sessions` | Session summaries; supports `ETag` and `If-None-Match`. Derived fields: `settled` (loading the session would record nothing), `pending_bug_reports`, and `watchers` (connected viewers, also of an unloaded session). |
| `POST /sessions` | `{"id":"...","cwd":"/absolute/server/path","permissions":"ask"}`; returns a summary. |
| `GET /sessions/{id}/events?after=0` | Observe durable replay and live frames. Add `claim=1` to take control. |
| `POST /sessions/{id}/fork` | `{"id":"...","seq":7}`; copy context through a persisted message into an ordinary session. |
| `POST /sessions/{id}/claim` | Take control without a stream; no body. |
| `POST /sessions/{id}/input` | `{"id":"...","text":"Explain this project","mode":"queue"}`. |
| `POST /sessions/{id}/interrupt` | `{"turn":"..."}`; interrupt the named turn. |
| `POST /sessions/{id}/discard` | `{"input":"..."}`; discard an undelivered input. |
| `POST /sessions/{id}/decide` | `{"approval":"...","approved":true}`; resolve an approval. |
| `POST /sessions/{id}/answer` | `{"question":"...","answers":[{"text":"Use Rust"}]}`; one reply per query. |
| `POST /sessions/{id}/project-association` | `{"request_id":"...","expected_revision":0,"project_id":"..."}`; durable grouping-only CAS. |
| `POST /sessions/{id}/settings` | Change `provider`, `model`, or `effort`. |
| `POST /sessions/{id}/close` | Archive; `{"keep_workspace":true}` retains a managed workspace. |
| `POST /sessions/{id}/archive-cleanup` | `{}`; confirm resource teardown for a closed, completed archive without changing its recorded decisions. |

Association responses separate acknowledged and current revisions; see [association protocol](projects.md#association-protocol) for retries and organizational project state.

Retry a fork with the same target ID
and boundary; a different request with that ID fails. To send an optional first
prompt, claim the resulting session and submit a queued input with a stable input
ID and unchanged payload. These are separate operations: retain both identities
across partial failures. Forks use ordinary archive behavior.

Creation uses server defaults for omitted settings. An explicit `cwd` is a path
on the server. Use `general:true` for an empty managed directory, or creation-time
[volume inputs](volumes.md) for copied working files.
For session settings changes, empty fields keep their current values. Supplying
`provider` without `model` selects that provider's default model; if none exists,
supply a model. See [providers](providers.md) for selection and credentials.

A new claim replaces the previous controller. Claim before submitting new input
or changing turn state. Observer streams do not claim control. Closing a stream
or client leaves session execution running.

For example, after creating session `0123456789abcdef0123456789abcdef`, claim it:

```sh
curl --unix-socket /tmp/ev-api/ev.sock \
  -H 'X-Ev-Client: api-example' -X POST \
  http://localhost/v1/sessions/0123456789abcdef0123456789abcdef/claim
```

Submit input with the same client identity. To start work, send nonblank text or
attachments. Text is limited to 1 MiB of UTF-8 bytes. Blank text with no attachments
is a successful no-op and records no input event. Nonempty input starts work using
the configured provider and the server account's tool access:

```sh
curl --unix-socket /tmp/ev-api/ev.sock \
  -H 'X-Ev-Client: api-example' -H 'Content-Type: application/json' \
  -d '{"id":"fedcba9876543210fedcba9876543210","text":"Explain this project","mode":"queue"}' \
  http://localhost/v1/sessions/0123456789abcdef0123456789abcdef/input
```

Use `queue` to wait for the current turn, or `steer` to deliver input during active
work. Successful core actions return `200` with `{}`. Acceptance of new work means
the server recorded the request, not that a model or tool finished it. Follow the
`input`, delivered user `message`, and `turn.end` events to observe execution.
Approvals and questions can keep accepted work waiting for a human response.

## Follow events and reconnect

Session streams use `application/x-ndjson`: one JSON object per newline. Use
`curl -N` to display incoming frames without output buffering:

```sh
curl -N --unix-socket /tmp/ev-api/ev.sock \
  -H 'X-Ev-Client: api-example' \
  'http://localhost/v1/sessions/0123456789abcdef0123456789abcdef/events?after=0'
```

The stream sends persisted records after `after`, a transient `live` frame, and
then new events. The `live` frame restores the current controller, activity, and
partial answer. When the session unloads or loads during the stream, the server
sends the records it lacked and another `live` frame, so `live` frames can repeat
mid-stream. A quiet stream sends `ping` frames every 15 seconds.

Persisted records have a positive `seq`. Transient frames such as `live`, `text`,
`status`, and `control` have no durable sequence. They update presentation and do
not replace recorded messages. Save the last durable sequence you successfully
processed, and reconnect with that value as `after`. Do not advance it for pings
or partial text. A cursor beyond the journal returns `409` with code `cursor`;
rebuild the local projection from `after=0`.

A slow reader can lose its connection. Reconnect and replay rather than treating
disconnect as session completion. Ignore an incomplete trailing NDJSON line; it
has not delivered a complete event. Handle unknown event kinds without discarding
their raw data if you maintain a durable local copy. See the
[event definitions](../crates/ev-protocol/src/event.rs) for payloads.

`Client::follow` observes without claiming, reconnects after transport loss, and
reports `Signal::Reset` when its cursor must restart. It also reports unreadable
persisted events. Applications that require raw-record admission can use
`follow_raw`; inspect its public documentation for cancellation and cursor rules.

## Inspect and message sessions passively

These routes never load, recover, claim, or wake a session. They need `X-Ev-Client` and the usual
transport authentication. Native session tools apply task-tree policy and
approvals before they call these routes; an authenticated client is trusted.

| Method and path | Request or result |
| --- | --- |
| `GET /peers?after=0&limit=10` | `PeerList`: summaries in session ID order; `after` is a listing offset; `limit` is 1 to 20. |
| `GET /peers/{id}?after=0&limit=10` | `PeerPage`: a summary with recent delegation edges, and public records after the sequence `after`. `limit` 0 returns the summary only. |
| `POST /peers/{id}/mail` | A `Mail` envelope for that recipient; returns `{"id":"...","duplicate":true}` on a repeated delivery. |

`next_after` and `has_more` continue a page; the cursor also passes events that
have no public record. A record's `digest` is a SHA-256 of its public projection,
not a checkout revision. The mail `id` must equal `mail_id(from, key, to)` from
`ev_protocol::peer`. The server does not authenticate `from`: an authenticated
client can claim any sender session, and the recipient's header says that the
identity is claimed. Machine routes accept only letters, digits, and `-._:@`.
A repeated envelope is a no-op; a different text or evidence
under the same identity returns `409 / conflict`. A busy recipient journal
returns `503 / unavailable`; retry the same envelope. A closed recipient returns
`410 / closed`. Mail never starts a turn: a running turn delivers it at its next
safe boundary as a user message with a `mail` field and attributed text.

## Errors and retry ambiguity

API errors contain `{"error":"explanation","code":"machine_readable_code"}`.
Check the code as well as the HTTP status. Common cases include `400 / invalid`,
`401 / unauthorized`, `404 / not_found`, `409 / not_controller`, `409 / cursor`,
`410 / closed`, and `503 / unavailable`. Local-only operations over a network
connection return `403 / forbidden`. A storage operation can also return an
uncertain outcome; reconcile the journal before assuming it failed.

Retry an input with the same ID and payload when its acknowledgement is lost.
An already accepted input ID is a no-op; use a new ID for new work. The Rust
`Client::submit` retries I/O failures using that same identity. A connection error
after another mutation does not prove the server rejected it. Inspect the resulting
state or use that operation's identity/version contract before retrying. Do not
blindly replay approvals, file writes, or resource creation.

## Extended API

This page covers the session integration path. The maintained route definitions
and JSON allowlists are in [the server dispatcher](../crates/ev-server/src/api.rs)
and its route modules. Public request types and client methods live in
[ev-client](../crates/ev-client/src/lib.rs) and [ev-protocol](../crates/ev-protocol/src/lib.rs).

For feature behavior and prerequisites, read [tools](tools.md), [voice](voice.md),
[projects](projects.md), [volumes](volumes.md), [automation](automation.md), and
[remote machines](remote.md). For state ownership, read [architecture](architecture.md);
for connection or execution failures, read [troubleshooting](troubleshooting.md).
