# Voice and dictation

Dictation inserts speech into a message draft. Voice attaches a live spoken
conversation that can delegate work to the coding session. Both currently need
a Codex subscription login on the local Mac, even if the coding session uses
another provider or runs remotely.

## Prerequisites

Use macOS on arm64 or amd64, a microphone, and `codex login`. Voice also needs
audio output; headphones help prevent feedback. Grant microphone access to
the responsible app or terminal in macOS System Settings.

In **Settings > Defaults**, enable **Dictation** or **Realtime** on the local
machine. These use the Codex subscription adapter. Public API keys do not
replace its login. Voice uses an experimental subscription protocol whose
availability can change independently of ev.

## Dictate a draft

In the viewer, focus the message box:

1. Hold left Option-Space.
2. Wait for **Listening**, then speak.
3. Release either key to finish.

Confirmed text appears in the editable draft. It is never sent automatically.
Review it, then press Enter to send. Esc or Cancel discards the dictation;
focus loss or switching session/window also cancels and restores the old draft.
Recording is limited to five minutes.

Dictation does not use the clipboard or require Accessibility/Input Monitoring.
Captured audio goes to the subscription transcription service. ev does not save
the audio or provisional transcript; text you send becomes ordinary history.

## Talk to a session

Attach to a session and enter `/voice`, or use Cmd-Shift-V in the viewer.
Wait for the live status before speaking. One voice conversation runs at a time;
starting it on another session moves it there.

| Command | Action |
| --- | --- |
| `/voice` | Start here or show status |
| `/voice status` | Show the active attachment |
| `/voice mute` | Stop listening without ending voice |
| `/voice unmute` | Resume listening |
| `/voice off` | End voice without stopping accepted session work |

The Realtime assignment selects the voice. `EV_VOICE` overrides it in the local
server environment. The coding session keeps its provider, directory, tools,
and permission mode.

The voice model cannot run coding tools directly. It sends requested work as
input to the session, which reports progress and results. A spoken acknowledgment
is not proof that a command ran. Check the transcript for the actual outcome.

**Spoken approval does not authorize tools.** Approve by typing or clicking in
the existing approval interface. `/voice off` does not cancel work already
accepted by the session; use Esc to interrupt that turn.

## Remote sessions and data

The local server owns microphone capture and playback. A remote coding session
receives text delegations and transcript context, not the microphone stream.
The local voice service still sends audio to OpenAI through your subscription.

Starting voice sends a bounded handoff of the session's title, summary, goal,
plan, and recent conversation. Ending it adds up to 8 KiB of role-labeled transcript context
to the session's next turn. Transcription and spoken claims can be wrong.

Normal operation records final transcript lines, voice lifecycle events, and
delegations in the session journal, not audio. Developer audio fixtures can
explicitly record playback; see the implementation's
[Rust voice implementation](../crates/ev-voice/src/lib.rs).

Voice stops on explicit shutdown, session closure, server shutdown, or an audio
or connection failure. It does not automatically reconnect or replay requests.
Inspect session results before repeating a request after a failure.
