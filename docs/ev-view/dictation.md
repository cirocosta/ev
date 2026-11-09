# Dictation

Computer-wide dictation lets you hold left Option-Space in any macOS app,
speak, and have the viewer, ev's macOS desktop app, type the transcript into
the focused field as you speak.
Microphone audio streams over a WebSocket to ChatGPT's transcription service
at `chatgpt.com`, using your OpenAI Codex subscription through the ChatGPT
account you use with the Codex command-line tool. It needs network access;
transcription does not run locally. Read the [Viewer overview](README.md)
first and sign in with that tool (`codex login`). The viewer reads its
credentials from `$CODEX_HOME` (default `~/.codex`);
[Providers and settings](../providers.md) covers credentials.

## Turning it on

Dictation is off by default. Once enabled, its microphone menu bar item
shows status text in its tooltip and menu. To enable it:

1. Open **Settings**, then **General**.
2. Click **Dictation: Off** so it reads **Dictation: On**.
3. Click **Save** and grant the permissions described in
   [Permissions](#permissions).
4. Focus a text field, hold left Option-Space, and wait for **Listening...**
   before speaking. Words appear as you talk, and earlier words can change
   as the transcript is revised.
5. Release either key to finish. Wait for **Transcribing...** to end before
   moving the caret or submitting: the final text can still replace what you
   see.

A role picks which connection (one configured model backend entry) handles
a kind of work. The default provider settings already enable the `dictation`
role and select the required Codex connection. If you change it
under **Settings** > **Defaults** for the machine marked **(local)**, keep
its **Dictation** row **Enabled** and pick a connection with the `codex`
adapter, the Codex subscription integration. Otherwise, each attempt (one
use of the hotkey) fails with a menu bar error, even when **Dictation: On**
is saved. Dictation reads provider settings from the viewer's `$EV_HOME`
(default `~/.ev`), not another machine's configuration. To change these
settings, read [Connections and roles](../providers.md#connections-and-roles).
`Subscription::new` in
[dictation.rs](../../crates/ev-provider/src/dictation.rs) rejects a disabled
role or a connection that does not use the `codex` adapter.

The **General** tab's toggle changes only the form until **Save** succeeds.
To disable dictation, click **Dictation: On** so it reads **Dictation: Off**,
then click **Save**.
The saved key is `dictation`, a Boolean that defaults to `false`. The viewer
applies it at launch and after each successful Settings load or save. For the
location of `settings.json`, read
[Settings file](../providers.md#settings-file).
`EV_VIEW_DICTATION=0` overrides the saved value and disables dictation in any
build. The viewer turns dictation on or off in
[ev-view/dictate.rs](../../crates/ev-view/src/dictate.rs). The Settings form
calls that code after a successful load or save in
[settings.rs](../../crates/ev-view/src/settings.rs).

If dictation is off at launch, the viewer creates no keyboard event tap,
shows no menu bar item, and requests no permission. An event tap is a macOS
callback that receives keyboard events before the focused app does. Once
installed, it remains until the viewer quits. Disabling dictation hides the
menu bar item and cancels any active dictation the same way Escape does, so
the viewer tries to erase the text that dictation typed. The installed tap
then passes every event through. See
[lib.rs](../../crates/ev-dictation/src/lib.rs).

Only left Option counts. Right Option, both Option keys, or Option-Space with
Cmd, Ctrl, Shift, or Fn passes through to the app. Caps Lock does not block
the hotkey. Without an active tap, Option-Space reaches the app and can type
a non-breaking space. The detector in
[hotkey.rs](../../crates/ev-dictation/src/hotkey.rs) consumes the initiating
Space press, its repeats, and its release.

Closing the last viewer window leaves dictation working because the process
stays alive. Quitting the viewer stops it.

## Permissions

On the first enable, the viewer requests:

- **Accessibility**, under **System Settings** > **Privacy & Security** >
  **Accessibility**, to intercept the hotkey and type the transcript. The
  viewer detects a grant without a relaunch.
- **Microphone**, to capture your speech. If access is denied, enable it under
  **System Settings** > **Privacy & Security** > **Microphone**.

The menu bar can show missing-permission messages before an attempt starts,
including **allow ev in System Settings > Privacy & Security > Accessibility**
or a microphone-denied message. The permission requests and Accessibility
polling live in
[permissions.rs](../../crates/ev-dictation/src/permissions.rs). The tap reads
keycodes and modifiers, not the text of unrelated keystrokes. Dictation sends
your recorded audio to ChatGPT's transcription service at `chatgpt.com`.

Run `make signing-setup` once per macOS user account for stable local signing;
see [macOS packaging](development.md#macos-packaging). Setup changes your login
Keychain and code-signing trust. Later installs discover that identity across
clones without per-checkout setup. If absent, `make install` signs ad hoc and
warns; macOS can then drop permission grants after rebuilds. The bundle ID stays
`dev.ev.view`. Ordinary builds never create certificates or change trust.
`make dev-install` adds debug information but uses the same signing policy.

If Accessibility shows ev enabled but the viewer still asks for access:

1. Quit the viewer.
2. Run `tccutil reset Accessibility dev.ev.view` to clear its Accessibility
   grant.
3. Add `~/Applications/ev.app` again under **Accessibility**.
4. Relaunch the viewer and check that dictation works in a text field.

## Mental model

Dictation runs inside the viewer process. The viewer links `ev-dictation`,
a Rust library crate that coordinates the global hotkey,
typed text, and native indicators. That crate uses the `ev-voice` crate for
audio capture and remote transcription, and the `ev-provider` crate for
Codex subscription policy and credentials.
`ev dictate --stdio` is a separate command-line frontend to the same audio and
transcription code; see [ev-cli/dictate.rs](../../crates/ev-cli/src/dictate.rs).

Every app's keyboard input waits for the tap callback, so the tap runs on its
own thread rather than the viewer's main thread, which draws the interface.
The coordinator also has its own thread: it starts one dictation attempt,
handles transcript revisions, and posts synthetic keystrokes. Audio and
lifecycle updates go to the capsule, the small on-screen indicator described in
[Indicators and cues](#indicators-and-cues). They pass through a latest-value
mailbox, which holds the newest state and audio peaks, without waiting for
text insertion.

```mermaid
flowchart LR
  tap["Keyboard event tap<br/>own thread"] -->|"start, finish, cancel"| coord["Coordinator<br/>own thread"]
  coord -->|"control attempt"| voice["ev-voice<br/>capture and transcription"]
  voice -->|"audio"| service["chatgpt.com"]
  service -->|"transcript"| voice
  voice -->|"transcript revisions"| coord
  coord -->|"focus-checked edits"| typist["Typist<br/>synthetic keystrokes"]
  voice -->|"waveform and lifecycle"| mailbox["Latest-value mailbox"]
  coord -->|"status"| mailbox
  mailbox -->|"one queued delivery"| overlay["Capsule<br/>main thread"]
  coord -->|"status"| menu["Menu bar and cues<br/>main thread"]
```

The tap thread runs a macOS event loop (`CFRunLoop`) in
[hotkey.rs](../../crates/ev-dictation/src/hotkey.rs). It receives events,
consumes the hotkey, and sends gestures (start, finish, and cancel signals)
to the coordinator. When macOS disables the tap because a callback was slow
or because of user input, the thread turns the tap back on. When
`EV_DICTATION_DEBUG` is set, it also samples how long each keyboard event
took to reach the tap callback. Read
[Debugging and fixtures](#debugging-and-fixtures) for the summaries. The
coordinator accepts only one dictation at a time. Pressing again while the
preceding attempt finishes or shuts down does nothing, but the tap still
consumes Space.

Releasing before the microphone is ready discards the attempt without a
transcript. Every recording has a 300 s ceiling. At that limit, recording
stops automatically; transcription then has up to 15 s to deliver final text.
The same finishing deadline applies when you release the hotkey. See
[coordinator.rs](../../crates/ev-dictation/src/coordinator.rs) and
[ev-voice/dictate.rs](../../crates/ev-voice/src/dictate.rs). The remote
endpoint and streaming protocol live in
[transcription.rs](../../crates/ev-voice/src/transcription.rs).

## How text is inserted

The typist posts synthetic Unicode keystrokes instead of pasting, so it does
not touch the clipboard. It compares each transcript revision with the text
it has typed, keeps their shared prefix, backspaces the changed tail, and
types the replacement. Line breaks become spaces to avoid submitting a form
mid-dictation. See [typist.rs](../../crates/ev-dictation/src/typist.rs).

Before each keystroke, the typist checks that the app focused at the start
still has focus. If focus is unknown or has moved, the coordinator abandons
the whole dictation, cancels capture, and ignores later transcript updates.
The menu bar shows **focus moved to another app; dictation stopped**. Events
are addressed to the starting process, so a focus change between the check
and posting cannot redirect them to another app. The native posting code is
in [sys/native.rs](../../crates/ev-dictation/src/sys/native.rs);
[sys.rs](../../crates/ev-dictation/src/sys.rs) selects platform bindings or
non-macOS stubs.

The check compares process IDs, not fields or caret positions. Within the
same app, synthetic keys reach the currently focused control and caret. This
also applies to the viewer's composer, its message input: there is no
special insertion transaction or submission guard.

Escape while holding cancels the attempt and tries to erase its text.
Erasure sends backspaces at the current caret, only while the original app
still has focus. If focus has moved, nothing is erased; if focus changes
partway through, erasure stops. Moving the caret within the same app can
make those backspaces erase unrelated text.

## Indicators and cues

A small ivory capsule appears above the Dock on the pointer's display. It
does not take keyboard focus or mouse clicks. While listening, an ochre
contour follows the centered audio peak trace. Starting shows a dim neutral
line. Finishing pulses a neutral line until transcription completes. An
error shows a flat ochre line for 3 s, while the menu bar keeps the diagnostic.
Cancellation and completion hide the capsule.

The waveform represents the latest 160 ms of audio in 5 ms bins. Native
32-bit floating-point input supplies the peaks, polled every 10 ms; file
fixtures and unsupported native formats use frame-derived peaks. A
latest-value mailbox allows at most one queued main-thread delivery. Core
Animation interpolates the contour between deliveries. The macOS reduced
motion preference disables waveform and finishing animations. These are
implementation timings, not measured microphone-to-screen latency. See
[overlay.rs](../../crates/ev-dictation/src/overlay.rs) and
[overlay/native.rs](../../crates/ev-dictation/src/overlay/native.rs).

The menu bar item shows a symbol and one of these status lines, defined in
[status.rs](../../crates/ev-dictation/src/status.rs):

- **Hold left Option + Space to dictate**
- **Starting microphone...**
- **Listening...**
- **Transcribing...**
- An error message for a failed attempt or a missing Accessibility or
  Microphone grant.

The start, stop, and error cues are bundled Waveform Audio File Format (WAV)
files loaded by [menu_bar.rs](../../crates/ev-dictation/src/menu_bar.rs). They
ignore the viewer's **Sounds: Off** setting and `EV_VIEW_SOUNDS=0`. Turn
dictation off to silence its cues.

## Debugging and fixtures

On macOS, preview the capsule without a microphone, credentials, hotkeys, or
synthetic keystrokes:

```sh
ev-view dictation-preview
```

The preview checks each state as it displays it and asserts that the panel
cannot take keyboard focus or become the main window (in macOS terms, key
or main), ignores mouse events, and leaves the frontmost app unchanged.

The end-to-end test drives the real desktop. It launches a scratch viewer
with its own `$EV_HOME`, posts the hotkey, feeds a spoken WAV file in place
of the microphone, and checks the text that TextEdit receives. It also
clears `~/Library/Logs/ev-dictation.log`, takes focus, and opens and closes
unsaved TextEdit documents. It requires terminal Accessibility access,
network access, and a Codex login. Do not type while it runs. Read
[e2e.sh](../../crates/ev-dictation/tests/support/e2e.sh) before running it:

```sh
make dictation-e2e
```

| Variable | Effect |
| --- | --- |
| `EV_DICTATION_INPUT` | Replaces the microphone with a WAV file containing 16-bit signed pulse-code modulation (PCM), mono, at 24 kHz. |
| `EV_DICTATION_DEBUG` | When set, adds gestures, update kinds and lengths, publish-to-render delays, and tap-delay summaries to the state log. |
| `EV_DICTATION_PREVIEW_STEADY` | In the preview, shows 1 s of quiet listening, then continuous synthetic peaks. |
| `EV_VIEW_DICTATION` | `0` disables dictation in any build, regardless of the saved setting. |

A process paused under LLDB can delay every app's keystrokes, including input
to the debugger. Set `EV_VIEW_DICTATION=0` before launching a viewer you plan
to pause.

The state log at `~/Library/Logs/ev-dictation.log` records startup, tap
installation, errors, and character counts for completed attempts. It does
not record transcript text. With `EV_DICTATION_DEBUG` set, tap-delay summaries
cover 500 keyboard events, including key-down, key-up, and modifier changes.
Their format is `tap delay n=500 p99=<n>ns max=<n>ns`, with delays in
nanoseconds. Batching avoids a log write for every event on the tap's input
path. See [log.rs](../../crates/ev-dictation/src/log.rs) and
[hotkey.rs](../../crates/ev-dictation/src/hotkey.rs). Fixture input and
credential paths are configured in
[config.rs](../../crates/ev-dictation/src/config.rs).

## Pitfalls and invariants

Keep focus, the caret, and the target field unchanged until transcription
finishes. The process-level focus guard does not protect against edits or
submission within the same app.

| Behavior | Consequence |
| --- | --- |
| Dictated text uses keycode 0 with a Unicode payload; keycode 0 is A on QWERTY. | Keycode-based handlers can read dictated text as `a`: the [Composer](composer.md) question form can pick option A, the image annotation editor can switch tools, and Vim normal mode can run commands. |
| Escape is consumed only while holding the hotkey. | After release, Escape reaches the app; in the viewer it can interrupt a running turn (the model's work from its input through its final reply). |
| Secure Input (a macOS mode that hides keystrokes from other apps) or sleep can hide the key release. | Capture can continue to the 300 s ceiling, and the next Space can be consumed. |
| [Voice](composer.md#voice-and-sound), a spoken conversation with a session (one unit of agent work), can run alongside computer-wide dictation. | The local ev server captures voice audio; the viewer captures dictation audio. Speech can reach both. |
| Errors use a brief capsule state, a cue, and a menu bar line. | Check the menu bar if nothing is typed, including when `codex login` is missing. |
| Enter immediately after release submits partial text. | Final text can land in the emptied field. |

While the capsule is visible, macOS counts it as a visible window. If all
viewer windows are closed, clicking the Dock icon during that interval does
not reopen one. This is a bug.
