# Talk to a session with /voice

`/voice` attaches a spoken conversation to the session you are in. The
session keeps its model, directory, history, tools, and permission mode.
The voice is not a second coding agent: it has no tools, and it delegates
work to the session. Typed input still goes to the session as before.

Voice uses an experimental ChatGPT subscription protocol (the
`gpt-live-1-codex` model over WebRTC), not the public OpenAI Realtime API.
API keys do not replace the subscription login, and the service can change
independently of ev.

## Start

You need macOS on arm64 or amd64, a microphone, and audio output. Use
headphones to keep the speaker out of the microphone. Allow microphone
access for your terminal application in System Settings, under Privacy &
Security > Microphone.

Sign in to Codex with your ChatGPT subscription (`codex login`); voice uses
the same credentials as the Codex models, even when the session uses
another model. Then attach to a session and enter:

```text
/voice
```

Wait for `ev: voice live; speak to the session.`, then speak. While voice
is live, the status row shows `Voice live` and the line being spoken.

The default voice is `maple`. To pick another, set `EV_VOICE` to one of
`arbor`, `breeze`, `cove`, `ember`, `juniper`, `maple`, `sol`, `spruce`,
or `vale` for the local server, then restart it with `ev stop`.

## Controls and permissions

| Command | Effect |
| --- | --- |
| `/voice` | Start voice on this session, or show its status if it is already live here. |
| `/voice status` | Show whether voice is live, and on which session. |
| `/voice mute` | Stop listening to the microphone without ending voice. |
| `/voice unmute` | Listen again. |
| `/voice off` | End voice. The session's work is unchanged. |

Voice never grants permissions. Answer approval prompts by typing or
clicking. Spoken approval and the voice assistant's statements are not
authorization. Turning voice off does not stop work the session already
accepted; use Esc to interrupt a turn.

## How work flows

When you ask for repository, file, shell, or coding work, the voice model
delegates it. Each delegation becomes input to the session, carrying what
you said, and steers a running turn at its next step. The session reports
back to the voice:

- accepted: the input is in the session's log;
- running: a turn is working on it, with tool progress;
- done or failed: the turn's final answer, or why it failed.

Progress is not completion. A spoken acknowledgment is not proof that a
command ran or a change succeeded: check the transcript for results.

When voice starts, the voice model gets a bounded handoff of the session:
its title and summary, goal, plan, and the tail of its conversation. When
voice ends, a bounded, role-labeled summary of what was said enters the
session's conversation at its next turn, so the agent knows what was
discussed. Transcripts can be inaccurate, and the voice assistant's
statements are not verified facts.

## Sessions on other machines

Voice runs in the local server of the machine you sit at, which owns the
microphone and the speaker. The session can run on another machine of
your tailnet (`ev resume --remote xps ID`, then `/voice`): only text
crosses the network. That machine needs an ev server of the same API
version; update it first if voice refuses it. One voice runs at a time;
starting it on another session moves it there.

## Privacy

Voice sends microphone audio and the bounded session handoff to OpenAI
through your ChatGPT subscription, whatever model the session uses. ev
never stores audio, except when you ask a test server to record playback
(see below). It stores the final transcript lines, and the start
and end of each conversation, as `voice` events in the session's log, and
each delegation as the session's input.

Voice stops when you turn it off, when the session closes, when the server
stops, or when audio or the connection fails; ev then reports why. It
does not reconnect or replay requests by itself. Check the session's
results before you repeat a request: work may still be running or may
already be done.

## Developer notes

- `internal/voice/realtime` speaks the subscription protocol: the call,
  WebRTC media, Opus, and the sideband.
- `internal/voice/audio` owns native capture and playback through
  AudioToolbox and purego (no cgo), plus test sources.
- `internal/voice` is the controller: the voice lifecycle, the bounded
  transcript, delegations, and results.
- `internal/voice/attach` runs a server's voice: one attachment to a
  target (a session, in process or through its machine's server), its
  state, and its stream.

The transport and native audio derive from Maple commit
`8df85d31d6c4d16932075fb1537b3b859c6e5b41` through gx; see
[the transport notes](../internal/voice/realtime/README.md).

The local server serves `GET /v1/voice`, `POST /v1/voice`
(`{"action":"start","machine":"xps","session":"<id>"}`, `stop`, `mute`,
`unmute`), and `GET /v1/voice/events` (NDJSON: `state`, `level`,
`transcript`, `request`, and `ping` frames), to clients on its socket only.
`POST /v1/sessions/{id}/voice` appends a voice event to a session.

To test without a microphone or speaker, start a throwaway server with
test audio. `EV_VOICE_INPUT` plays a WAV file of PCM16 mono at 24 kHz as
the microphone, then silence; `EV_VOICE_OUTPUT` is `none` to discard
playback, or a path that records it as WAV. `GET /v1/voice` then answers
`"source": "file"`; scripts should check it before they start voice.
Clients that spawn a server pass their environment on, so set the
variables for every process:

```sh
say -o /tmp/ask.aiff "Ask the session to list its files."
afconvert -f WAVE -d LEI16@24000 -c 1 /tmp/ask.aiff /tmp/ask.wav
export EV_STATE=/tmp/ev-voice-test EV_VOICE_INPUT=/tmp/ask.wav EV_VOICE_OUTPUT=none
ev serve --tailscale=false &
ev
```

An optional live test opens a real subscription call with synthetic
speech; it needs the subscription login and never opens a microphone:

```sh
EV_VOICE_LIVE_TEST=1 go test ./internal/voice/realtime -run '^TestSubscriptionLive$' -count=1
```
