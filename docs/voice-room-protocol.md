# Live Voice rooms

A room connects one client to one open session. The client owns the
microphone and speaker. The session server sends audio to Codex and
records final lines in the session. The server needs a Codex subscription
connection for the `realtime` role to carry a call.

To enter text in a draft, use [Mac dictation](macos.md#dictate-a-draft)
or [read audio from a pipe](dictation.md).

[Room routes](http-api-routes.md#session-voice-rooms) |
[Rust client](../crates/ev-client/src/room.rs) |
[Swift call state](../apps/apple/EvKit/Sources/EvVoice/VoiceCall.swift) |
[Mac transport](../apps/macos/Sources/AssistantKit/LocalRoom.swift) |
[iOS transport](../apps/ios/EvMobile/Voice/RoomParts.swift) |
[Server](../crates/ev-server/src/voice/room.rs)

## Try admission without audio

Save this script as `room.sh`. Start a [test server](quickstart.md) and
pass the full ID of an open test session to `sh room.sh ID`. It needs
curl, jq, OpenSSL and Python 3. It briefly reserves a room, checks for
a change and releases the room. It never opens the media connection,
reads a microphone or contacts a voice provider.

```sh
#!/bin/sh
set -eu

id=${1:?pass the full ID of an open test session}
socket=${EV_STATE:-"$HOME/.local/state/ev"}/ev.sock
rooms=http://localhost/v1/sessions/$id/voice/rooms
client="room-$(openssl rand -hex 16)"
attempt=$(python3 -c 'import uuid; print(uuid.uuid4())')
room_api() {
    curl -fsS --unix-socket "$socket" -H "X-Ev-Client: $client" \
        -H "X-Ev-Voice-Attempt: $attempt" -H 'Content-Type: application/json' "$@"
}
room_api "$rooms"
printf '\n'

body=$(jq -nc --arg a "$attempt" '{
    attempt:$a, version:1, format:"pcm_s16le_24000_mono_20ms"
}')
release_room() {
    code=$(room_api -X DELETE -o /dev/null -w '%{http_code}' "$rooms") || return 1
    test "$code" = 204
}
trap 'release_room || echo "Release unconfirmed" >&2' EXIT
opened=$(room_api --data "$body" "$rooms")
room=$(printf '%s' "$opened" | jq -er --arg a "$attempt" '
    select(.attempt == $a and .generation > 0) | .room | strings | select(length > 0)
')
revision=$(printf '%s' "$opened" | jq -er .revision)
printf '%s\n' "$opened" | jq -e '{room, generation, revision, state}'
room_api "$rooms/$room?since=$revision" | jq -e .
release_room
trap - EXIT
printf '%s\n' 'Released'
```

On success the first line is `"ready"` or `"disabled"`. A closed
session or invalid Realtime configuration can return HTTP 400 instead.
Admission can still return `connecting` with the role disabled.
The server starts the provider only after media attaches.
Expect `{"unchanged":true}` if the revision still matches, then `Released`.

## Join a call

Use the [normal HTTP access rules](http-api.md#check-the-server).
Keep the same destination, session ID and `X-Ev-Client` through release.
Make a fresh lowercase UUIDv4 per attempt. Keep it private and send it
in `X-Ev-Voice-Attempt`, including on the WebSocket upgrade.

Paths here are relative to `/v1/sessions/{id}/voice/rooms`.

1. `GET` the collection to check availability. This reserves nothing.
2. `POST` the version, format and attempt as in the script. Check that
   the response repeats the attempt. Keep the returned `room` and
   `generation` together. A duplicate request for a retained attempt
   returns its snapshot. One session can hold one running room. A
   server can hold up to four.
3. Upgrade `GET /{room}/media?generation=N` to WebSocket over HTTP/1.
   Attach once. The ten-second startup deadline starts at admission.
4. Read `GET /{room}?since=R` with the last revision. Keep the previous
   snapshot on `unchanged`. On a full reply check the identity again
   and replace the snapshot. Omit `since` for a full refresh.
5. Wait for `ready`, `listening`, `speaking` or `muted`. Stop sending audio
   when the call enters `ending`, `ended` or `error`.

The generation stays fixed for the lifetime of a room. A revision
identifies one snapshot. The two epochs identify which audio the
receiver should still accept.

`transcripts` holds up to 64 recent lines. A partial line can change in
place. Match it by `id` within this room and generation. Use the
[session event stream](http-api.md) for history. The same utterance can
reach the room and session views. Match the room, generation and
utterance ID. Equal text can belong to two different lines.

`final` ends a caption in the room. The client can see it before
the server writes the corresponding `voice` event. Only the matching
`utterance` in the journal confirms the write. An `end` event closes
the room even if a write failed. The Swift clients clear the remaining
previews for that room and flag missing final lines. They never resubmit
the words as a new request.

## Send and receive audio

Room protocol **1** uses `pcm_s16le_24000_mono_20ms`. Send one binary
WebSocket message per 20 ms. Each message contains exactly 976 bytes.
All fields are little-endian.

| Byte offsets | Field | Value |
| --- | --- | --- |
| 0 to 7 | Sequence | Unsigned 64-bit integer. Start at one and increase in each direction. |
| 8 to 15 | Epoch | Unsigned 64-bit integer. Use `capture_epoch` for the microphone and `epoch` for playback. |
| 16 to 975 | PCM | 480 signed 16-bit samples, mono, 24 kHz. |

Keep increasing the sequence across epoch changes. The server rejects
zero, a repeated or decreasing sequence, a bad packet size or a text
message. It discards audio before the provider is live, while muted
or when the capture epoch differs. The first capture epoch can be zero.

Answer Ping with Pong. The server sends a Ping every two seconds.
At each heartbeat it checks whether the last Pong is more than six
seconds old. A dropped connection, stalled writer or lost heartbeat
can produce `cause: "media_lost"`. Read the last snapshot for the reason.

## Control and release

`POST /{room}/control` with the current generation and one action. For
example, a client in generation 3 can interrupt playback with this body.

```json
{"generation":3,"action":"interrupt"}
```

- `mute` and `unmute` change the capture epoch when mute state changes.
  Drop buffered microphone audio and use the new `capture_epoch`.
- `interrupt` cuts off playback. Immediately stop playing the current
  epoch. Ignore late packets from it. Flush queued audio before playing
  the first packet of a newer epoch.

Controls can return HTTP 409 before the room is ready or if the
generation differs. Never apply a delayed command to a different room.

To end a known room, send `DELETE /{room}?generation=N`. If admission's
reply got lost, send `DELETE` to the collection with the original attempt
header. Only `204` confirms release by attempt. A `404` cannot confirm
it. The server blocks a racing admission for that attempt for ten
seconds. A cancelled or expired admission returns HTTP 409. Retry
release on the original route if needed. Start the next call with a
new attempt.

## Test the wire format

These tests use local fixtures. They cover packet bytes, a lost
admission reply, duplex audio, a stalled writer and room release.

```sh
cargo test --locked -p ev-protocol --lib voice_room
cargo test --locked -p ev-client --lib room::
cargo test --locked -p ev-server --lib voice::room
```

See the [packet definition](../crates/ev-protocol/src/voice_room.rs)
and [server tests](../crates/ev-server/src/voice/room/tests.rs).
