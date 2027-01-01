# HTTP routes

Start with the [HTTP guide](http-api.md) for a complete exchange.
For GitHub, MCP and SSH, see [Integration routes](http-api-integrations.md).

The [dispatcher](../crates/ev-server/src/routes.rs) checks the route and
caller before reading the body. Replace each `{name}` with one URL-encoded
path component. Most JSON requests have a 2 MiB limit.

| Access | `X-Ev-Client` | Listener |
| --- | --- | --- |
| open | Optional | Any |
| open, local | Optional | Unix socket |
| client | Required | Any |
| local | Required | Unix socket |

All requests still need the listener's authorization. A local-only route
returns HTTP 403 over the network. A client ID identifies a controller.
It grants no additional access.

## Server

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/info` | open | Read API version, build, capabilities, defaults and owner domain. |
| `GET /v1/pairing` | local | Get the phone pairing address and optional token. Keep the reply private. |
| `POST /v1/shutdown` | open, local | Stop the daemon for all clients. |
| `GET /v1/server/machine` | client | Read machine health. |
| `GET /v1/server/timing` | client | Inspect cumulative request, lock, sync and turn timings. |
| `GET /v1/machines` | local | List discovered servers. Use `refresh=true` to skip the cache. |
| `GET /v1/directories` | local | List subdirectories of `path`. Check `truncated` after 2,000 names. |
| `GET /v1/activity` | client | Read session activity since `since`, e.g. `90m` or an RFC 3339 timestamp. |

If `GET /v1/info` cannot read or apply the provider settings, the error
includes `"reason":"provider_settings"`. The server is running. The local
shutdown route still works. Other requests can fail for the same reason
without this field.

## Jira

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/jira/mine` | client | List assigned tickets. Pass `next_cursor` as `cursor` for the next page. |
| `GET /v1/jira/issues/{key}` | client | Read one ticket, its parent and up to 100 children. |

## Providers

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/models` | client | List providers, models and supported efforts. |
| `GET /v1/providers/metrics` | client | Read request metrics for `window=15m` or `1h`. |
| `GET /v1/providers/settings` | client | Read `config`, `effective`, `overrides`, `revision` and `can_manage`. |
| `PUT /v1/providers/settings` | local | Replace `config` at a known `revision`. |
| `PUT /v1/providers/defaults` | client | Replace `defaults` at a known `revision`. |
| `PUT /v1/providers/{name}/credentials` | local | Store a credential with `revision`, `source` and `key`. |
| `DELETE /v1/providers/{name}/credentials` | local | Remove the credential at a known `revision`. |

## Sessions and assistants

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions` | client | Read session summaries as an array. Supports `ETag`. |
| `GET /v1/session-page` | client | Page through summaries with an opaque cursor. |
| `POST /v1/sessions` | client | Create a session. Reusing an ID can return the existing session. |
| `PUT /v1/assistant` | client | Open the default assistant. Send `{}`. Can create or roll a chapter. |
| `PUT /v1/assistant/labels` | client | Replace the default assistant's labels at the observed `revision`. |
| `GET /v1/assistants` | client | Read `primary` label metadata and `named` entries without opening a chapter. |
| `POST /v1/assistants` | client | Create a named profile with optional `labels`. Opening a chapter is a separate action. |
| `PUT /v1/assistants/{id}/labels` | client | Replace the named assistant's labels at the observed `revision`. |
| `PUT /v1/assistants/{id}/open` | client | Open the named assistant. Can create or roll a chapter. |
| `PUT /v1/assistants/{id}/name` | client | Save `name` at the observed `revision`. |
| `PUT /v1/assistants/{id}/instructions` | client | Save `instructions` at the observed `revision`. |
| `GET /v1/sessions/{id}` | client | Read one summary and its `ETag` without loading the session. |
| `DELETE /v1/sessions/{id}` | client | Delete an archived session. |
| `GET /v1/sessions/{id}/incarnations/{incarnation}/linked-status` | client | Sample loaded local children without waking them. |
| `GET /v1/sessions/{id}/events` | client | Follow NDJSON after sequence `after`. Optional `view=compact`. |
| `POST /v1/sessions/{id}/commands` | client | Send one [session command](http-commands.md). Check the receipt before assuming admission. |
| `GET /v1/sessions/{id}/inputs/{input}` | client | Check one input's admission and disposition without reading its text. |
| `GET /v1/sessions/{id}/questions` | client | List asynchronous questions in posting order. |
| `GET /v1/sessions/{id}/questions/{question}` | client | Read a card and its target. |
| `POST /v1/sessions/{id}/questions/{question}/{action}` | client | Reply to, resume or close a card. The body limit is 128 KiB. |
| `PUT /v1/sessions/{id}/archive` | client | Close the session. Cleanup can remove an owned workspace. |
| `DELETE /v1/sessions/{id}/archive/workspace` | client | Retry previously recorded workspace cleanup. |
| `DELETE /v1/sessions/{id}/incarnations/{incarnation}/archive/workspace` | client | Retry cleanup only for the given incarnation. |
| `POST /v1/sessions/{id}/forks` | client | Fork into `id` at `seq`. Guard the source with `expected_incarnation`. |
| `POST /v1/sessions/{id}/label` | client | Ask a model to regenerate the title and summary. |
| `PUT /v1/sessions/{id}/labels` | client | Replace organizational labels without waking the session. |
| `GET /v1/sessions/{id}/verdicts` | client | Read audit verdicts. |
| `GET /v1/sessions/{id}/changes` | client | List changed files in first-edit order. |
| `GET /v1/sessions/{id}/changes/file?path=PATH` | client | Inspect the recorded change for a path. |
| `POST /v1/sessions/{id}/coordination` | client | Exchange delegation updates between servers. |

For `POST /v1/sessions`, put `provider`, `model` and `effort` at the top
level. For `POST /v1/volume-sessions`, put them in the `settings` object.
Both routes return HTTP 400 for unknown top-level fields, including the
retired `project_id` and `permissions` fields. The volume route also rejects
unknown keys in `settings`. Even `"permissions":"full-access"` prevents the
session from starting. Use `labels` to organize sessions.

A [fork](sessions.md#fork-a-conversation) selects a recorded message
by sequence. Keep the target `id`, source incarnation and sequence for
retries. A successful final reply can carry its turn result into the
copy. The session summary marks a copied result with `ended.inherited`.
Skip the Finished notification and audit for this result. A turn
that ends in the new session replaces this summary.

### Conversation labels

Servers with `session-labels-v2` accept a `labels` array on session
and named assistant creation. A key occurs once per conversation.
The server sorts the array by key. Send `[]` to clear all labels.

```json
{"labels":[{"key":"area","value":"macOS"},{"key":"project","value":"ev"}]}
```

Use at most 32 labels. A key starts with an ASCII letter or digit.
The remaining characters can also include `.`, `_`, `-` and `/`. The
limit is 128 bytes. A value takes 1 to 256 UTF-8 bytes, without
commas, controls, or leading or trailing whitespace. Comparisons
use the exact bytes, including case.

Filter `GET /v1/session-page` with a URL-encoded pair such as
`?label=project%3Dev`. Use `?label=unlabeled` for an empty label set.
Keep the same filter when using the next cursor.

For an open regular session, take `incarnation` and `label_revision`
from its summary. Send both with a fresh request ID and the full
set to `PUT /v1/sessions/{id}/labels`. For an older session with no
`incarnation`, use an empty string for `expected_incarnation`.

```json
{
  "request_id": "92409166ca484345a1f3266fa4ca159c",
  "expected_incarnation": "63c7fecf6546465ab1ff4a3db3e3cefb",
  "expected_revision": 3,
  "labels": [{"key":"project","value":"ev"}]
}
```

Only retry the same body with that ID. The receipt contains
`request_id`, `labels`, `revision` and `current_revision`. If the two
revisions differ, another edit followed yours. Read the list again.

Assistant labels belong to the profile across chapters. Use
`GET /v1/assistants` to read `primary` (the default assistant's
`revision` and `labels`) or a `config` from the `named` array. Each
named entry also has a nullable `current` chapter. If `primary` is
null, its label metadata is unavailable. Send `revision` and the
complete `labels` to the corresponding assistant labels route. The
response contains the updated default metadata or named config.
After a conflict, read the profile again before making another edit.

## Nonblocking session questions

`ask_async` posts a card. The model can keep working. For a question
that blocks a turn, use [`question.answer`](http-commands.md#answer-a-blocking-question).

`GET /v1/sessions/{id}/questions` returns up to eight outstanding
cards, oldest first. Append `/{question}` to read a specific card,
including a closed one. An unknown card returns HTTP 409. Neither
read takes control.

Save the returned `target` with `card`. The target names the owner
(`server_id` and `account_id`), session, question and durable `lineage`.
On new sessions this lineage is the incarnation. Keep it unchanged
across reconnects. Never substitute `X-Ev-Lineage` from an event
stream or use a fork to answer the original card.

| `card.status` | What to do |
| --- | --- |
| `open` | Offer Reply and Close. The turn that posted the card may have ended. |
| `reply_queued` | Wait. The answer can join a running turn or start a new one. |
| `journaled` | The server recorded a user message. Provider delivery can still be uncertain. |
| `delivery_interrupted` | Inspect `answers` and `attempt`. Offer Resume or Close. |
| `closed` | Stop. A closed question cannot accept a new reply. |

Send `POST /v1/sessions/{id}/questions/{question}/{action}`. The path's
last component must match the nested action. For example, send this
shape to `/reply`, using the saved target and a fresh operation ID
of 32 lowercase hexadecimal characters.

```json
{
  "target": {
    "owner": {"server_id": "SERVER", "account_id": "ACCOUNT"},
    "session": "SESSION", "lineage": "CARD_LINEAGE", "question": "QUESTION"
  },
  "operation_id": "OPERATION",
  "action": {"action": "reply", "answers": [{"options": [1]}]}
}
```

* `reply` takes one answer per question, in order. Choose nonblank
  `text` up to 4,000 characters or distinct zero-based `options`.
  Combining both fails.
  Multiple selections require `multiple:true`. The serialized answers
  must fit in 16 KiB.
* `resume` takes `{"action":"resume","interrupted_input":"ATTEMPT"}`.
  Copy `card.attempt`. A later interruption requires a new operation
  and the latest attempt. Do not resume a `delivery_uncertain` answer.
* `close` takes `{"action":"close"}`. It closes an open or interrupted
  card without submitting work.

The receipt contains `seq`, `question`, `operation_id` and, for Reply
or Resume, an `input` ID. After a lost reply, repeat the original
request. The server first checks the target and session. A changed
lineage or a child stop in progress returns 409, an archived session
returns 410 and an unready workspace returns 503. After those checks,
a matching replay returns the receipt without posting another
input or taking control. A different action with the same ID conflicts.
Use top-level `take_control:true` only for an explicit takeover.

See [the CLI example](scripting.md#reply-to-a-card) and the
[wire types](../crates/ev-protocol/src/async_question.rs).

## Schedules

See [Inspect a scheduled turn](schedules.md) for pagination and
delivery states.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/schedules` | client | Page through stored schedules in ID order. Follow `next_after`. |
| `GET /v1/schedules/{id}` | client | Read the grant, its current revision and recent runs. |
| `DELETE /v1/schedules/{id}` | client | Remove a terminal schedule. Its ID remains reserved. |
| `POST /v1/schedules/{id}/cancel` | client | Revoke the observed grant with `revision`. |
| `POST /v1/schedules/{id}/pause` | client | Pause future admissions at `revision`. Clear the pending occurrence. |
| `POST /v1/schedules/{id}/resume` | client | Resume at `revision`. Skip ticks missed during the pause. |
| `POST /v1/schedules/{id}/revise` | client | Replace future instructions and timing at `revision`. |
| `POST /v1/schedules` | client | Grant a timer or ticker for a session and its observed incarnation. |

## Review watches

See [Watch submitted GitHub reviews](schedules.md#watch-submitted-github-reviews)
for registration, retry and delivery.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `POST /v1/review-watches` | client | Baseline one PR for `review_submitted` and an exact session incarnation. |
| `GET /v1/review-watches` | client | List active and cancelled watches, pending counts, errors and next attempts. |
| `POST /v1/review-watches/{id}/cancel` | client | Stop new admissions. Inputs already queued keep their place. |

## Files and attachments

See [editor reads, save conflicts and image uploads](http-files.md)
for examples. The [records example](http-files.md#inspect-the-result)
also shows how to page through a journal.

With `workspace-preview-v1` in `/v1/info`, pass `expected_incarnation`
and `expected_root` (the chapter's absolute `cwd`) to the files, changes
and document GET routes. A mismatch returns 409. Both fields are required
for `document/file`. Read only relative paths there. The server refuses
links below the root. A matching `known_version` returns HTTP 200 with
JSON `null`. Keep the editor's broader `file` route for trusted paths.

For `changes` and `changes/file`, supplying `expected_root` also limits
the working files read for the diff. Only paths inside that root appear.
The optional `outside` count reports omitted files. Pass a relative path
for a single patch. If a file has become a link, its row has a note and
no patch. Ordinary editor requests keep their existing behavior.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions/{id}/file` | client | Read UTF-8 text, version and optional Git baseline. Limit 2.5 MiB. |
| `GET /v1/sessions/{id}/file/head` | client | Fetch a deferred baseline with `path` and the earlier `head_version` as `version`. |
| `PUT /v1/sessions/{id}/file` | client | Save `path`, `content` and the observed `version`. |
| `GET /v1/sessions/{id}/files` | client | List one directory. Check `truncated` after 2,000 entries. |
| `GET /v1/sessions/{id}/files/status` | client | Read Git status for a directory listing. |
| `GET /v1/sessions/{id}/files/all` | client | List up to 50,000 working tree paths. |
| `GET /v1/sessions/{id}/image` | client | Read a PNG, JPEG, GIF or WebP file. Limit 8 MiB. |
| `GET /v1/sessions/{id}/document/file` | client | Preview workspace text by `path`. Returns content and version. Limit 2.5 MiB. |
| `GET /v1/sessions/{id}/document/image` | client | Read a document image with `path` and `expected_root`. Raster limit 8 MiB; `.svg` files are returned as opaque bytes, limited to 256 KiB. |
| `GET /v1/sessions/{id}/incarnations/{incarnation}/transcript` | client | Read a committed journal as UTF-8 JSONL. Limit 2.5 MiB. |
| `GET /v1/sessions/{id}/incarnations/{incarnation}/records` | client | Stream committed journal records after `after` in their stored form. |
| `POST /v1/sessions/{id}/incarnations/{incarnation}/blobs` | client | Upload an image to a specific incarnation. |
| `GET /v1/sessions/{id}/blobs/{ref}` | client | Read stored attachment bytes by reference. |
| `GET /v1/sessions/{id}/skill/file` | client | Read a file in a skill. |
| `PUT /v1/sessions/{id}/skill/file` | client | Save a versioned skill file. |
| `GET /v1/sessions/{id}/skill/files` | client | List a skill directory. |
| `GET /v1/sessions/{id}/skill/files/status` | client | Read status for a skill directory. |
| `GET /v1/sessions/{id}/skill/image` | client | Read an image in a skill. |

## Previews and Git

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions/{id}/visual-preview` | client | Render a recorded Mermaid or SVG block as PNG. |
| `POST /v1/mermaid-preview` | client | Render up to 16 KiB of Mermaid source as PNG. |
| `POST /v1/git/review` | client | Inspect a worktree on the server. Send an absolute `root` and an `operation`. |

## Terminals

See [Run a terminal on the session host](http-terminals.md) for
the Desk demo, the binary protocol and reconnect rules.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `POST /v1/terminals` | client | Start a shell for `session` with terminal `id` and `size`. |
| `GET /v1/terminals` | client | List terminals, including retained shells with `exited: true`. |
| `GET /v1/terminals/{id}` | client | Read a terminal's session, directory and exit state. |
| `GET /v1/terminals/{id}/attach` | client | Upgrade to WebSocket for terminal input and output. |
| `DELETE /v1/terminals/{id}` | client | Close the terminal and stop the shell. |

## Peers

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/peers` | client | Page through session peers. Use `after` and `limit` (up to 20). |
| `GET /v1/peers/{id}` | client | Page through a peer's records. |
| `POST /v1/peers/{id}/mail` | client | Deliver mail to the target session. |

## Volumes and workspaces

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/volumes` | client | List stored volumes. |
| `GET /v1/volumes/{handle}` | client | Read one volume's metadata. |
| `PUT /v1/volumes/{handle}` | client | Create a volume from a nonempty tar stream. Limit 16 GiB. |
| `DELETE /v1/volumes/{handle}` | client | Remove the volume. |
| `GET /v1/volumes/{handle}/archive` | client | Download tar. A failure during streaming breaks the transfer. |
| `POST /v1/volumes/pull` | local | Pull from another server. Send `machine` and `volume`. |
| `POST /v1/volume-sessions` | client | Create a session with a working directory composed from `inputs`. |
| `POST /v1/sessions/{id}/workspace` | client | Retry failed workspace preparation. Watch events for completion. |

## Notifications and voice

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/notifications/events` | client | Stream a notification snapshot followed by updates as NDJSON. |
| `POST /v1/notifications/read` | client | Mark selected `ids` or `all` notifications read. |
| `POST /v1/notifications/{id}/act` | client | Submit the observed notification `state` and selected `action`. |
| `GET /v1/dictation` | local | Upgrade to one [Codex dictation](dictation.md#local-socket) over WebSocket. |
| `GET /v1/voice` | local | Read local voice service state. |
| `PATCH /v1/voice` | local | Set either `active` or `muted`. |
| `GET /v1/voice/events` | local | Stream local voice state followed by updates as NDJSON. |

## Session voice rooms

See the [room protocol](voice-room-protocol.md) for admission, media
packets, epochs and release after a lost reply.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions/{id}/voice/rooms` | client | Check room configuration. This does not reserve a room. |
| `POST /v1/sessions/{id}/voice/rooms` | client | Admit a new attempt for a session. |
| `DELETE /v1/sessions/{id}/voice/rooms` | client | Release by attempt header when the room ID is unknown. |
| `GET /v1/sessions/{id}/voice/rooms/{room}` | client | Read a snapshot. Use `since` to check a revision. |
| `DELETE /v1/sessions/{id}/voice/rooms/{room}` | client | Release a specific room generation. |
| `POST /v1/sessions/{id}/voice/rooms/{room}/control` | client | Mute, unmute or interrupt the specified generation. |
| `GET /v1/sessions/{id}/voice/rooms/{room}/media` | client | Upgrade to the generation's single binary media connection. |
