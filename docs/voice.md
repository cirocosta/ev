# Voice and dictation

Voice has two separate paths. Dictation converts speech into draft text.
Realtime voice holds a spoken conversation that can send work to a session.
Both use the audio host's Codex login and provider-role configuration.

Native microphone and speaker access currently requires macOS. A Rust backend
on another platform can run text sessions without native audio. File-based
audio inputs support testing without a microphone.

See [installation](install.md), [providers](providers.md), and
[troubleshooting](troubleshooting.md) for prerequisites and failures.

## Prepare the audio host

Install Codex and run `codex login` on the host that captures audio. In that
host's provider settings, choose **Automatic** for its Codex connection.
A login on a remote session's execution host does not configure local audio.

Under **Settings > Defaults**, enable the role you need:

| Role | Purpose | Selection |
| --- | --- | --- |
| Dictation | Speech to text in the draft editor | Codex connection; no model field |
| Realtime | Spoken conversation | Codex connection; `gpt-live-1-codex` |

The realtime voice defaults to `maple`. Supported voice names are `arbor`,
`breeze`, `cove`, `ember`, `juniper`, `maple`, `sol`, `spruce`, and `vale`.
`EV_VOICE` overrides the selected voice name.

The session's text provider is independent of these roles. You can speak to a
session whose text turns use another connection.

Native audio uses a Swift helper. macOS must allow microphone access for the
process that runs it. Computer-control permissions do not replace microphone
permission. A headless host without a usable audio session cannot capture
native microphone audio.

## Dictate a draft

In the macOS viewer, click the microphone beside Send to start dictation. Click
it again to finish. You can also hold **left Option + Space** while speaking,
then release Space or left Option to finish. Releasing those keys does not stop
a recording started by clicking. Clicking again before the microphone is ready
cancels startup; clicks while transcription is finishing do not restart it.

A quiet rising tone confirms that the microphone is recording, not merely
starting. A quiet falling tone indicates that capture has stopped, including
cancellation or failure after recording began. These cues use the macOS alert
volume and respect **Settings > Notifications > Sounds** and `EV_VIEW_SOUNDS=0`.

The transcription is inserted into the draft; it is not submitted automatically.
Review it, then send it with the normal editor controls.

Press Escape or change focus to cancel. A failed or canceled attempt preserves
the draft. Editor actions are suspended during capture so they do not race with
the arriving transcript.

Dictation is unavailable while realtime voice is attached or connecting. End
voice before starting dictation. Each dictation attempt has a five-minute limit.

Dictation runs through the local `ev dictate` helper. The helper resolves the
local dictation role before opening audio. If authentication or role selection
changes during an attempt, it can fail; start a new attempt after fixing the
configuration.

## Start a spoken conversation

Select a session in the viewer and use **Start or End Voice** from the session
menu. The action starts an attachment or closes the current attachment. Voice
controls also expose mute and unmute.

The viewer attaches through its local server, even when the selected text
session is on another machine. Microphone capture, speaker output, and realtime
credentials belong to that audio server. Session tools continue to run on the
selected session's execution host.

A server owns one realtime attachment at a time. Starting another attachment
closes the previous one. Ending voice closes the audio and realtime connection;
it leaves the text session running.

The spoken conversation can submit a request as durable session input and
follow the resulting work. Speech does not change session tool permissions.
Use the session's normal approval controls for pending effects. See
[tools](tools.md) for permission modes and [sessions](sessions.md) for steering
and interruption.

The attachment captures its selected realtime connection at startup. A later
logout or incompatible configuration change can stop credential refresh.
Restart voice after correcting the configuration.

## Use the dictation helper directly

`ev dictate` is a single-attempt helper for programs that manage dictation.
It writes newline-delimited JSON events to standard output and reads control
lines from standard input. Keep diagnostics separate from this event stream.

```sh
ev dictate --stdio
```

Send `finish` followed by a newline to finish capture, or `cancel` followed by
a newline to cancel. Events include:

| Event | Meaning |
| --- | --- |
| `ready` | Capture is ready |
| `level` | Current audio level |
| `preview` | Interim text |
| `finishing` | Capture has ended; transcription is completing |
| `final` | Final text |
| `error` | Attempt failed |

Do not treat a preview as the final transcript. Consume the final event or error
before starting the next attempt.

For a file-based attempt:

```sh
ev dictate --input /absolute/path/input.wav
```

Input must be WAV with PCM16 mono audio at 24 kHz. It still requires configured
Codex authentication and can make a provider request. It is not an offline
transcription mode.

## Diagnose audio failures

Check the host that actually owns audio, then check these conditions:

- The appropriate role is enabled and points to a logged-in Codex connection.
- The Swift helper can run on macOS and has microphone permission.
- No other realtime attachment is replacing the one you are using.
- Dictation is not competing with an active realtime attachment.
- The target machine remains reachable for remote session updates.

For controlled realtime testing, `EV_VOICE_INPUT` selects a WAV input file and
`EV_VOICE_OUTPUT` selects an output file or `none`. These settings belong to the
audio server process. They are distinct from `EV_VOICE`, which selects a voice.
Do not set file overrides when you expect microphone and speaker audio.

The [HTTP API](http-api.md) exposes voice state, control, and event streaming.
Use [remote access](remote.md) to diagnose target reachability independently
from local microphone or login errors.

## Implementation references

- [Dictation CLI and role binding](../crates/ev-cli/src/dictate.rs)
- [Dictation protocol](../crates/ev-voice/src/dictate.rs) and [WAV format](../crates/ev-voice/src/audio.rs)
- [Viewer dictation state](../crates/ev-view/src/session/dictating.rs)
- [Server voice attachment](../crates/ev-server/src/voice.rs#L41)
- [Voice ownership and target events](../crates/ev-voice/src/owner.rs#L56)
