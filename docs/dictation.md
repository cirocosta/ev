# Dictation

`ev dictate` sends audio to Codex and writes one JSON object per
line to stdout. A client can show previews, then insert the final
text into a draft. This command runs on the client machine. It does
not start a session or submit the text to a model as a prompt.

An app that captures its own audio can send it through the
[local socket](#local-socket). On the Mac, [dictate a draft](macos.md#dictate-a-draft)
or [dictate into another app](macos.md#dictate-into-another-app). Use a
[Live Voice room](voice-room-protocol.md) for a two-way call.

## Test the reader without audio

This example needs Python 3, `ev` on `PATH` and the default dictation settings.
It deliberately passes an empty file. The WAV reader rejects it
before the command opens a microphone or contacts a provider.

```sh
python3 - <<'PY'
import json
import subprocess

with subprocess.Popen(
    ["ev", "dictate", "--input", "/dev/null"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    text=True,
    encoding="utf-8",
) as child:
    for line in child.stdout:
        event = json.loads(line)
        if event["type"] == "error":
            print(event["error"])
    print("exit", child.wait())
PY
```

The pipe keeps stdin open. With stdin closed, cancellation can
win the race with the format check and suppress the error.

Expect a WAV format error followed by `exit 0`. A client must read
the events **and** check the process status. An option or provider
configuration error can stop the command before the first event.
Read stderr for that case.

## Transcribe a file

This step sends the recording to the configured Codex subscription.
Use a file you have permission to send. Check `codex login status`
and run `codex login` if needed. Check `defaults.dictation.enabled`
in the client's [provider settings](server.md#change-the-defaults).
It defaults to `true`.

Use a mono 24 kHz PCM16 WAV, at most 48 MiB. Only the first five
minutes can be transcribed. Replace `IN` with your recording and
choose one converter.

* FFmpeg on Linux or macOS
  ```sh
  ffmpeg -i IN -ac 1 -ar 24000 -c:a pcm_s16le OUT.wav
  ```
* macOS built-in tools
  ```sh
  afconvert -f WAVE -d LEI16@24000 -c 1 IN OUT.wav
  afinfo OUT.wav
  ```

Run this in a terminal and leave stdin open.

```sh
ev dictate --stdio --input OUT.wav
```

1. Wait for `ready` with `source` set to `file`. Playback to the
   transcriber runs in real time.
2. When the recording's duration has passed, type `finish` without
   spaces and press Return. Finishing early cuts the recording
   short. At the end of the file, ev sends silence until you finish
   or the five minutes run out.
3. Wait for `final` or `error`. To discard a recording, type
   `cancel` and press Return.

Omit `--input OUT.wav` to capture the default microphone on macOS.
Grant microphone access to the host application first. Linux requires
`--input`. Without it, the command reports a microphone error on stdout
and can exit zero. `--stdio` is optional. Both forms use the same pipes.

## Connect an editor

Read stdout while capturing. Write commands as lowercase text lines
on stdin. Keep that pipe open until the last event. Piping a single
line from `echo` closes the pipe immediately. Pressing Ctrl-D on an
empty line in a terminal has the same effect. An unknown command or
a line over 64 bytes including the line ending produces `error` and
ends the recording. Start a new process to try again.

| Event | Action |
| --- | --- |
| `ready` | Check `source`, either `microphone` or `file`. Enable Finish. |
| `level` | Update the input meter from `level`. |
| `preview` | Replace the previous preview with `text`. |
| `finishing` | Keep reading while transcription completes. |
| `final` | Insert `text` once. It can be empty. |
| `error` | Discard the preview and show `error`. |

A `finish` before `ready` can stop startup without a final event.
Sending `cancel` or closing stdin cancels the request, even while
it is finishing. If the process exits without `final`, leave the
original draft intact.

See the [event fixture](../crates/ev-voice/tests/fixtures/stdio.ndjson)
for escaped quotes and newlines. The [stdio loop](../crates/ev-voice/src/dictate.rs)
handles control input and output. The [CLI](../crates/ev-cli/src/dictate.rs)
selects the local provider.

## Local socket

Open a WebSocket at `GET /v1/dictation` on the server's Unix socket.
Send [`X-Ev-Client`](http-api-routes.md) with the upgrade. The
server accepts one dictation at a time. A second request gets HTTP 409.
If the server is stopping, it returns HTTP 503.
The server uses its own dictation settings and Codex subscription.

1. Wait for `{"type":"ready"}` before starting capture. The server
   checks the role and login first. The first audio opens the Codex
   connection.
2. Stream mono 24 kHz signed PCM16, little-endian, in binary messages
   of 2 to 4,800 bytes. Send whole samples without a WAV header.
   Limit the recording to five minutes. A ten-second gap ends it.
3. Read text messages while sending audio. Replace the preview with
   each `{"type":"preview","text":"..."}`.
4. Stop capture, send the last samples, then send the text message
   `finish`. Insert only the `text` from a `final` message.
5. Close the socket after reading `final` or `error`. The server gives
   the client one second to close before it starts the close handshake.

Close the connection to cancel. On `{"type":"error","error":"..."}`
or a disconnect before `final`, discard the preview. The server never
adds the recording or transcript to a chat.

[Scripts](scripting.md) | [Documentation](README.md)
