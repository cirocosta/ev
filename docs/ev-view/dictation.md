# Dictation

Dictation types what you say into the text field that has keyboard focus,
in any macOS app. The ev viewer hosts it: while the viewer runs and the
setting is on, you hold left Option and Space, speak, and release. ev
sends the audio to a transcription service and types the words as they
arrive.

To turn it on, open Settings in the viewer, choose **General**, turn on
the **System-wide dictation** switch, and click **Save changes**.
Then put the caret in any text field, hold left Option + Space, say a
sentence, and release Space.

**Dictation is off by default. Turning it on installs a keyboard tap that
receives every key event in your login session, and each dictation sends
microphone audio to `chatgpt.com`. Read "What leaves your machine" before
you enable it.**

This page covers dictation into other apps. Talking to a session from the
message box is a separate feature; see [Composer](composer.md).

## How a dictation runs

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Starting: hold left Option + Space
    Starting --> Idle: release or Esc before the microphone opens
    Starting --> Error: failure
    Starting --> Listening: microphone ready
    Listening --> Transcribing: release, or 5 minute limit
    Listening --> Idle: Esc
    Transcribing --> Idle: final transcript typed
    Listening --> Error: failure
    Transcribing --> Error: failure
    Error --> Idle: after 3 seconds
```

| You do | ev does |
| --- | --- |
| Hold left Option, then press Space | Opens the microphone and remembers which app has focus |
| Speak | Types the transcript into that app and revises it as the service corrects earlier words |
| Release Space, or release left Option | Stops the microphone and types the final transcript |
| Press Esc while holding | Cancels and deletes what this dictation typed, if the same app still has focus |

The hotkey requires left Option alone: the gesture does not start with
right Option, or with Command, Control, Shift, or Fn held. The tap swallows
that Space press, its repeats, and its release, so the app does not receive
the non-breaking space that Option-Space normally types. The hotkey is
fixed; it is not in the viewer's shortcut settings.

ev types with synthetic key events, not the clipboard. Each update is
compared with what the dictation has typed so far; ev sends one Backspace
for each character after the first difference and then types the new
tail. Line breaks
in a transcript become single spaces, so dictation does not submit a chat
box or a form.

Text goes only to the app that had focus when you pressed the hotkey. If
another app takes focus, the dictation stops with `focus moved to another
app; dictation stopped`, and text that is already typed stays.

Only one dictation runs at a time. A new press is ignored while the
previous one finishes.

Turning the setting off cancels the current dictation and leaves text
already typed in place. Turning it on again cannot resume that attempt.

## What you see and hear

While the setting is on, a microphone icon sits in the menu bar. Its menu
has one status line:

| State | Menu bar line |
| --- | --- |
| Idle | `Hold left Option + Space to dictate` |
| Starting | `Starting microphone...` |
| Listening | `Listening...` |
| Transcribing | `Transcribing...` |
| Error | The error text |

A small capsule also appears above the Dock on every Space while a
dictation runs. It shows the live waveform of the microphone while you
speak, dims while the microphone starts, and stays for 3 seconds after an
error. The capsule ignores clicks and never takes focus. ev plays a short
sound when listening starts, when it stops, and on an error.

Closing the last viewer window leaves dictation working, because the
viewer process stays alive. Quitting ev stops it.

## Permissions

The first time you turn dictation on, macOS asks for two grants. Both are
in System Settings > Privacy & Security.

| Grant | Why | Without it |
| --- | --- | --- |
| Microphone | Records while you hold the hotkey | `microphone access denied; allow ev in System Settings > Privacy & Security > Microphone` |
| Accessibility | Lets ev watch for the hotkey and post key events | `allow ev in System Settings > Privacy & Security > Accessibility` |

ev checks once a second for the Accessibility grant and installs the
keyboard tap as soon as it arrives. You do not need to relaunch the viewer
for that grant.

## Which provider transcribes

Dictation uses the `dictation` provider role of the machine that runs the
viewer. The adapter of the role's connection is the engine setting: it
selects the engine that transcribes. ev never picks an engine from which
logins happen to exist. Only one engine exists today:

| Engine | Adapter | Credentials | Where audio goes |
| --- | --- | --- | --- |
| `codex` | `codex` | Your Codex CLI login (`codex login`) | `chatgpt.com` |

The role takes no model. The default configuration already assigns the
`codex` connection to this role, enabled, and provider settings saved by
earlier versions keep selecting the `codex` engine. See
[Providers](../providers.md) for roles and connections.

ev reads this configuration from `~/.ev` (or `EV_HOME`) and the login from
`~/.codex` (or `CODEX_HOME`). It checks the role before it opens the
microphone, so a disabled role never records. The `codex` engine reads
the login only after the microphone is ready, and checks the role again
before it does.

## What leaves your machine

- **Keys.** The tap receives key-down, key-up, and modifier events for
  the whole login session. It reads each event's key code and modifier
  flags, the repeat flag of a key-down, and a marker field that
  identifies the keys ev itself typed. It does not read the typed
  characters, and it does not store or send what it reads. It passes
  every event through unchanged except the hotkey's Space and the Esc
  that cancels. If the setting is off when the viewer starts, ev creates
  no tap and requests no grant. If you turn the setting off while the
  viewer runs, the tap that is already installed stays until you quit ev,
  but it returns every event without reading it.
- **Audio captured.** The microphone opens when you press the hotkey and
  closes when you release it or cancel. Audio is converted to 16-bit mono
  PCM at 24 kHz. One dictation records at most 5 minutes; at the limit ev
  stops the microphone and finishes the transcript.
- **Where audio goes.** ev streams it over a WebSocket to
  `wss://chatgpt.com/backend-api/dictation/stream`, authenticated with
  your Codex login token and account ID. The request asks for English
  (`"language":"en"`).
- **Log.** ev appends state changes and errors to
  `~/Library/Logs/ev-dictation.log`. The log records how many characters a
  dictation typed, never the transcript. Setting `EV_DICTATION_DEBUG` in
  the viewer's environment adds gestures, update kinds, transcript
  lengths, and tap delays.

## Troubleshooting

Errors appear in the menu bar line and in the log. An error from the
transcription side that names no next step has `; try again` appended,
for example `dictation provider role is disabled; try again`.

| Message | Cause and fix |
| --- | --- |
| `allow ev in System Settings > Privacy & Security > Accessibility` | Grant Accessibility. The tap installs within a second. |
| `keyboard tap refused; grant Accessibility access` | macOS refused the tap. Grant Accessibility, then turn the setting off and on. |
| `microphone access denied; allow ev in System Settings > Privacy & Security > Microphone` | Grant Microphone access. |
| `microphone needs permission in System Settings; restart ev and try again` | Grant Microphone access, then quit and reopen ev. |
| `microphone did not start; check microphone permission in System Settings and try again` | The microphone did not deliver audio within 10 seconds. |
| `dictation requires the configured Codex subscription` | The `dictation` role points to a connection whose adapter has no dictation engine; only `codex` has one. Fix it in Settings > Defaults. |
| `dictation provider role is disabled` | Enable the Dictation role in Settings > Defaults. |
| `dictation requires complete Codex credentials; run codex login` | Run `codex login` on this machine. |
| `dictation provider changed; restart dictation to use its new settings` | The role changed during a dictation. Start a new one. |
| `dictation could not connect; check the network and try again` | The WebSocket did not connect within its time limit. |
| `dictation did not finish in time; try again` | The final transcript did not arrive within 15 seconds of release. |
| `dictation is already active; finish it and try again` | Another dictation, here or in `ev dictate`, holds the microphone. |
| `focus moved to another app; dictation stopped` | Keep the target app focused until the final text arrives. |

If the hotkey does nothing and the menu bar icon is missing, the setting
is off or was not saved. If the viewer was started with
`EV_VIEW_DICTATION=0`, it never installs the tap; that switch exists so a
viewer paused in a debugger does not delay keystrokes in other apps.

## The `ev dictate` command

`ev dictate --stdio` runs one dictation without the viewer, the hotkey, or
typing. It applies the same provider role check, writes one JSON object
per line to standard output, and reads control lines from standard input.

| Output `type` | Meaning |
| --- | --- |
| `ready` | Capture started; `source` is `microphone` or `file` |
| `preview` | `text` holds the transcript so far |
| `level` | `level` holds the current input level |
| `finishing` | Capture stopped; waiting for the final transcript |
| `final` | `text` holds the final transcript |
| `error` | `error` holds the reason |

Write `finish` on a line to stop recording and get the final transcript,
or `cancel` to stop without one. Closing standard input cancels.

`--input FILE` transcribes a WAV file in place of the microphone. The file
must be 16-bit mono PCM at 24 kHz and at most 48 MiB. Microphone capture
works only on macOS, so on Linux `--input` is required:

```sh
afconvert -f WAVE -d LEI16@24000 -c 1 note.m4a note.wav   # macOS
ev dictate --stdio --input note.wav
```

## For contributors

- [lib.rs](../../crates/ev-dictation/src/lib.rs): install, the on/off
  switch, and the thread layout.
- [hotkey.rs](../../crates/ev-dictation/src/hotkey.rs): the hold detector
  and the event tap.
- [coordinator.rs](../../crates/ev-dictation/src/coordinator.rs): one
  dictation's phases, focus checks, and status.
- [typist.rs](../../crates/ev-dictation/src/typist.rs): the transcript diff
  and synthetic keystrokes.
- [overlay.rs](../../crates/ev-dictation/src/overlay.rs) and
  [menu_bar.rs](../../crates/ev-dictation/src/menu_bar.rs): the capsule
  and the status item.
- [permissions.rs](../../crates/ev-dictation/src/permissions.rs): the two
  grants.
- [dictate.rs](../../crates/ev-voice/src/dictate.rs) and
  [transcription.rs](../../crates/ev-voice/src/transcription.rs): capture,
  limits, the stdio protocol, the `Engine` that transcribes, and the
  WebSocket client.
- [dictation.rs](../../crates/ev-provider/src/dictation.rs): the provider
  role policy and engine choice shared by the viewer and the CLI.
- [dictate.rs](../../crates/ev-cli/src/dictate.rs): the `ev dictate`
  command.
- [dictation.rs](../../crates/ev-desk/src/dictation.rs) and
  [settings_ops.rs](../../crates/ev-desk/src/settings_ops.rs): how the viewer
  owns the service and applies successful persisted settings.

Run `ev-view dictation-preview` to see the capsule with synthetic data: it
uses no microphone, credentials, hotkey, or keystrokes.
