# Live voice room protocol (v1 preview)

A native client opens a room on the **same verified EV server and origin as
its open session**, even if another server is the default. On first Start,
explain that the microphone sends audio to that EV server and it relays audio
to Codex. The phone owns capture and playout. The server uses its own Codex
subscription and does not open an audio device or return provider credentials.
Do not fall back to another machine, to Dictate, or to on-device ASR/TTS.

Use EV's [existing authentication and trust rules](http-api.md#reach-the-server).
Use HTTPS/WSS for ordinary routed connections; an explicitly trusted network
listener is a separate trust boundary. Do not relax ATS. Reject redirects for
all room requests, including upgrades. Send the existing EV authentication and
`X-Ev-Client` attachment header on every request. An attachment name is not an
authentication credential. Generate a cryptographically random lowercase UUIDv4
for `attempt`. Send the same value as `X-Ev-Voice-Attempt` on status, control,
DELETE, and media upgrade; create only needs it in the JSON body. Treat it as
an attachment secret: do not log or persist it. Room snapshots are `no-store`.
Treat the verified server identity, origin, session,
attachment, room ID and generation as one local media ownership key.

## Admission and control

`GET /v1/info` advertises `voice-room-v1` in `capabilities`. This means the server
speaks the protocol, not that its realtime role or Codex login is configured.
A working coding role does not imply a working realtime role. The additional
`voice-room-release-by-attempt-v1` capability advertises release without a room ID.

Paths below are relative to `/v1/sessions/{session}/voice/rooms`. The session
must exist on this server. Create, status, and control return JSON snapshots
unless status confirms an unchanged revision. Errors use the EV JSON format.

| Method and suffix | Request and effect |
| --- | --- |
| `GET /` (no trailing slash) | Check the session owner's local Realtime configuration. Returns `"ready"` or `"disabled"`. No token fetch, room admission, or reservation. The owner validates again on startup. |
| `POST /` (no trailing slash) | `{"attempt":"<new UUID>","version":1,"format":"pcm_s16le_24000_mono_20ms"}`. Admit once and return the room snapshot. |
| `GET /{room}` | Read the snapshot, or [confirm it is unchanged](http-api.md#conventions) with `?since=<revision>`; does not renew the lease or resume audio. |
| `POST /{room}/control` | `{"generation":1,"action":"mute"}`. Actions: `mute`, `unmute`, `interrupt`. |
| `DELETE /` (no trailing slash) | Release the room admitted under `X-Ev-Voice-Attempt` for this session and attachment, even if still connecting or unattached. No body, room ID, or generation. `204` means no room is held for the attempt, whether or not one existed. Never admits a room. |
| `DELETE /{room}?generation=1` | End or cancel this generation only. `204` means cleanup released the session's room lease; a new attempt need not wait or retry because of this room. An evicted room returns `404`. |
| `GET /{room}/media?generation=1` | Binary WebSocket upgrade. Exactly one attachment; never reconnect it. |

Snapshot fields: `room` (opaque server-generated string), `attempt` (echoed),
`generation` (positive, increasing integer within a server process), `state`
(string), `muted` (boolean), `epoch` (positive playback epoch), `capture_epoch`
(nonnegative capture epoch), `error` (null or a
specific error string), `cause` (null, or `media_lost` when the room stopped
because its media socket dropped without a Close, as a network change does) and
`transcripts` (ordered array of ephemeral events).
The media format is exactly the one requested, or admission fails. The client
must serialize control requests and must not automatically retry an uncertain
`interrupt`. It can read the snapshot to learn the latest epoch.

Use a fresh attempt ID for each explicit Start. Use the same ID after an
uncertain create receipt to recover the existing admission, not to start a
second room. The server retains a bounded recent attempt history; clients must
not retry after the admission window (10 seconds), restart, or origin switch.
If ending after an uncertain create, use DELETE by attempt instead of replaying
POST. Wait for `204` before starting a replacement with a fresh attempt. DELETE
and admission share a lock. If DELETE wins the race, the server rejects a
creating POST for that attempt if its request reached the server handler less
than 10 seconds after the release decision (including requests already in
flight on the server). A POST that spends 10 seconds waiting for
admission, including reading its body, cannot create a room. If the bounded
cancellation history fills, DELETE can wait up to 20 seconds for space on each
wait, in addition to room cleanup. Other attempts can still be admitted. A
cancelled or timed-out DELETE does not acknowledge release: keep the old attempt
pending and retry DELETE with the same attempt ID. Do not send the replacement
POST until a DELETE returns `204`. Never reuse an ended attempt for POST.
A busy session, duplicate media attachment or stale generation returns `409`.
Wrong session or attachment returns `404`. Unsupported version/format is a
client error. Missing realtime configuration/login must surface explicitly,
not fall back. A distinct session may use another room, up to four active remote
rooms per server. Local CLI voice against the same server shares admission.
Legacy CLI voice through a different server against a remote coding target is
outside this authority; do not use it concurrently with a native room.

## Room state and ephemeral text

- `connecting`: admitted; provider, target or media is not yet ready. Do not send
  microphone packets and do not buffer pre-join speech.
- `ready`: provider and target are ready and the client media upgrade is attached.
  The UI can show Joined only after its local audio path is also ready.
- `listening` / `speaking`: joined with capture / reply PCM above the server's
  activity threshold in the last 250 ms. Silent packets still flow but do not
  keep either state active. This is a level heuristic, not speech detection.
- `muted`: joined with capture gated. The `muted` flag remains authoritative
  even when the assistant is speaking.
- `ending`: shutdown started. Stop capture and discard playback immediately.
- `ended` / `error`: terminal. A new room requires a fresh user action. With
  `cause` `media_lost`, a client may offer that action as Rejoin.

Attach the socket within 10 seconds of admission. A connected socket must
remain responsive to WebSocket ping/pong; media loss or prolonged backpressure
ends the room. A normal WebSocket Close also ends the room. EV attempts a
bounded Close frame on teardown when the transport still allows it. A lost
connection or stalled writer can still prevent delivery: read room status for
an abnormal end's diagnostic. The server logs the session, room, generation,
reason category and whether it flushed the Close frame, without logging media
or attempt credentials. A client must
reply to server pings (every two seconds); the server expires an unresponsive
media attachment after approximately six seconds. End, route failure, permission loss, and changing
server or session must stop capture and discard local playback before switching
UI context. End the old room best-effort on its own origin. Always check the
ownership key at playout, even for packets already dispatched to a local queue.

A room the person explicitly started stays joined across an app switch and a
locked screen. The iOS client declares the `audio` background mode for this,
keeps playback, and keeps capture open only while unmuted. Going to the
background or coming back never unmutes. When the system takes the audio away
(an audio session interruption, a media services reset), the client closes
capture and discards playback at once, even while the server still reports the
room joined, then ends the room and shows it as interrupted. Capture requires
the room joined, unmuted with a confirmed capture epoch, and local audio
available. Rejoin is a fresh Start with a new attempt, sent only after the old
room's DELETE returns `204` or `404`. The client does not wait for an
interruption's end, which the system may never deliver.

Poll status separately from the media socket. The transcript window contains
objects with `type:"transcript"`, `id`, `role` (`user` or `assistant`), `text`
and `final` (boolean). Entries appear in insertion order within the window;
updates, including finals and corrections, replace retained entries in place
by ID. A final supersedes its partial. This bounded window is for live display,
not durable replay. Finals
survive skipped polls within the window; recover committed text from the
session event feed. Do not send commands or approvals based on transcript text.

## Binary media

Each binary WebSocket message is one 976-byte packet. There is no JSON or
base64 audio, and no audio in logs, analytics or journals.

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | Unsigned little-endian sequence, starting at 1 in each direction |
| 8 | 8 | Unsigned little-endian capture or playback epoch, by direction |
| 16 | 960 | 480 signed little-endian 16-bit samples, mono, 24 kHz (20 ms) |

Sequence increases across epochs; gaps are permitted, repeats and regressions
are not played. Capture starts at the snapshot's `capture_epoch` (zero on
admission). Gate the microphone and discard local queued capture at mute tap;
keep it gated through the matching successful unmute reply. Stamp capture with
the acknowledged epoch at capture time, not when sending. The server drops
mismatched capture epochs without ending the room. A client must not fall back
to sending epoch zero when a server snapshot lacks `capture_epoch`; use matched
preview versions.

Playback carries the server's playback epoch. At interrupt tap, gate sink
submission before flushing local playout. Discard all packets while waiting
for that request's reply, including packets with a newer epoch. Reopen only
after a successful reply, rejecting anything older than its fence or a newer
already known epoch. A status poll is not a receipt: if a control response
is lost, end the room and require a fresh Start. This preview gates EV playback
until a subsequent provider response boundary or speech-stop event. It does
not promise an explicit cancellation of provider generation. The server also
increments the playback epoch when it flushes obsolete provider playback. Adopt a newer epoch from a
packet or status, never a lower one. Ignore packets for a previous ownership
key regardless of sequence/epoch. Do not retry audio or play accumulated audio
after a stall. The server accepts bursts of capture messages in one TCP write.
Its capture queue holds at most 100 ms (five packets), evicts the oldest on
overflow, and discards packets that have waited 100 ms in the queue. It ends
the room with `voice capture backlog persisted` only after at least one second
of repeated capacity overflow with no gap of 250 ms or more between overflow
events. Expiry alone does not count toward that limit.
The server attempts a WebSocket Close with that reason (code `1011`); poll
status if the transport cannot deliver it. Playback queues at most 80 ms
(four packets) besides a write in flight. It evicts the oldest on saturation,
discards frames aged 160 ms and discards obsolete epochs at the fence. The
250 ms socket write deadline still ends a stalled attachment. Ping, pong and
close frames are allowed. Text and malformed media messages are not.

## Regular session thread

Keep using `GET /v1/sessions/{session}/events?after={seq}` for durable history.
Use `seq` to resume the feed and deduplicate on replay. For `type:"voice"`,
the `voice` payload holds `action`, `by` and (for `action:"utterance"`) `role`,
`text`, and optionally `utterance_id`. When `/v1/info` advertises
`voice-room-journal-identity-v1`, new native room `start`, `end`, and `utterance`
records carry the snapshot's `room` and `generation`. The snapshot line's `id`
and the journal's `utterance_id` name the same line, including across partials,
finals, and corrections the server can still associate with that line in its
bounded transcript context. Compare all three fields within the same session on
the same server. A correction with the same key updates that rendered row. Keep a
preview until its matching journal row is displayed, not just received.

Neither the capability nor a room start implies that older or legacy attachment
records have these fields. Without room identity, an `utterance_id` is scoped to
the preceding legacy `start`; a missing or empty ID does not match a preview by
identity. Never infer the identity of a native-room preview from record order.
`role:"user"` is a committed voice utterance; `role:"assistant"` is a spoken
reply. Render both with voice provenance, not as typed turns. `action:"start"`
and `action:"end"` are lifecycle records, not speech. Never deduplicate by text: different utterances
can have identical words. A room partial/final preview is not another durable
row.

Delegation uses the same session input and turn linkage as typed work. An
event with `type:"input"` and `input.voice` is a delegated request: use
`input.voice.request`, `input.voice.human`, `input.voice.revision`, and
`input.voice.correction` (absent means false) for provenance. Use `input.id`
and the usual turn events for linkage. The linked user `message` has
`message.from:"voice"` and `message.input` equal to `input.id`. A correction can revise pending
work; it is not authorization to repeat completed work. Use the usual claim
and approval flow. Neither joining a room nor cutting in claims the coding
session, cancels its turn, or answers an approval. Ending the room leaves the
coding session and its journal open.
