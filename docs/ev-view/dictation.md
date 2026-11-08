# Dictation

Hold **left Option-Space** in any app, speak, and the words are typed into the
focused field as ev transcribes them. Release to finish. **Esc** while holding
cancels and erases what that dictation typed.

Dictation is the `ev-dictation` crate, hosted by `ev-view`, ported from
[dicta](https://github.com/cirocosta/dicta). It shares ev's dictation backend
(`ev-voice`) and provider policy (`ev-provider`), so it uses the same `~/.ev`
config and `~/.codex` login as everything else. It is **off until you turn it
on** in Settings > General > Dictation, and `ev dictate --stdio` remains a
separate frontend to the same backend.

## Turning it on

A tap that sees every keystroke is not for every viewer, so it is opt-in and
`"dictation": true` in `settings.json` is what turns it on. The viewer applies the
saved value at launch, and again whenever Settings loads or successfully saves
that file.

With the setting off, ev creates no tap, shows no menu bar item and asks for no
permission, even when Accessibility was already granted for the computer tool.

Closing the last window leaves dictation working, because the process stays
alive. Quitting ev stops it, and that is expected. Two viewers in different
`EV_STATE` scopes each install a tap; head insertion should make the newest
swallow the key before the older one sees it, and the older take over when the
newest quits, but that handover has not been measured on a Mac.

## Threads

Every keystroke in every app waits for the tap callback, so ev never runs the
tap on its drawing thread.

```mermaid
flowchart LR
  tap["Event tap<br/>own thread"] -->|gesture| coord["Coordinator<br/>own thread"]
  coord --> session["ev-voice session"]
  session -->|transcript| coord
  coord --> typist["Typist<br/>CGEvent keystrokes"]
  session -->|"waveform, lifecycle"| mailbox["Latest-value mailbox"]
  coord -->|status| mailbox
  mailbox --> overlay["NSPanel + CAShapeLayer<br/>main thread"]
  coord -->|status| menu["Status item and cues<br/>main thread"]
```

The tap thread runs its own `CFRunLoop` and only reads event fields. The
coordinator runs one dictation at a time: it starts ev's session, diffs each
transcript revision against what is already on screen, and posts keystrokes.
The main thread only draws.

Audio and lifecycle updates reach the main thread through a latest-value
mailbox with at most one queued delivery, so stale peaks cannot queue up behind
a busy frame. Core Animation interpolates the contour, so a late delivery delays
a new peak instead of freezing the wave.

## How text is inserted

The typist posts synthetic Unicode keystrokes rather than pasting, so the
clipboard is never touched and the same path works in native apps, browsers,
Electron apps and terminals. Each transcript update is diffed against the text
already on screen, so a revised word costs a few backspaces rather than a full
retype. Line breaks become spaces so a chat box cannot send mid-sentence.

Text only goes to the app that had focus when you pressed the hotkey. Before
posting each keystroke, ev checks that app still has focus; unknown or changed
focus stops the batch. Events are addressed to the starting process so a focus
change between the check and post cannot redirect them to another app.

The same synthetic keys reach ev-view and every other app. There is no special
composer transaction or Send guard. Within an app, keys go to the currently
focused control and caret, so do not move the caret, switch fields, or submit
until the final transcript arrives.

## The capsule

A small ivory capsule appears above the Dock on the pointer's display. It never
takes keyboard focus or mouse clicks. One warm ochre contour follows the centred
audio peak trace. Starting shows a quiet neutral line, finishing fades it, and a
brief still ochre waveform accompanies an error; the menu bar keeps the
diagnostic. Idle and Esc hide it.

The envelope covers the latest 160 ms of audio in 5 ms bins, supplied by a
native `Float32` input callback and read from a fixed-size snapshot every 10 ms.
WAV fixtures and unsupported native formats fall back to frame-derived peaks.

Reduced Motion disables the waveform and finishing animations. These timings
describe the implementation, not measured microphone-to-screen latency.

The menu bar shows ready, listening, transcribing and error states, and its item
is hidden while the setting is off. Start and stop cues are bundled with the
crate; like dicta's, they ignore the viewer's **Sounds** switch and
`EV_VIEW_SOUNDS=0`, which is a follow-up.

## Permissions

On the first enable, ev asks for:

- **Accessibility** (System Settings > Privacy & Security > Accessibility). It
  sees the hotkey and types the transcript, and dictation starts working as soon
  as access is granted, with no relaunch.
- **Microphone**, when prompted.

An install signed ad hoc changes its executable hash on every rebuild, so macOS
may treat the new build as a different app and forget both grants. Run
`make signing-setup` once: it creates an `ev Local Code Signing` certificate in
your login Keychain, trusted for code signing only, and pins its fingerprint in
the ignored `.signing.local.mk`. Later installs reuse it, and the grants survive.
Release archives from `make macos-app` stay ad hoc unless an identity is
configured, so their grants may not survive an update.

If Accessibility shows ev enabled and the app still asks for access, quit ev,
remove the stale entry with `tccutil reset Accessibility dev.ev.view`, add
`~/Applications/ev.app` again, and relaunch.

`CFBundleExecutable` is a launcher that execs `ev`, which execs `ev-view`, so
the final image after the execs is `ev-view`. The installer signs that binary
with the bundle's identifier (`--identifier dev.ev.view`) so a grant binds to one
identity instead of two.

A daemon started by ev.app is spawned without disclaiming responsibility, so
shell tools under a session may inherit ev's Accessibility grant. That is
unverified on a Mac; check `AXIsProcessTrusted` from a daemon started by the
installed app before relying on it.

## Behavior kept from dicta

These are deliberate, and each could become its own change if it starts to hurt:

| Behavior | Consequence |
| --- | --- |
| ev's key handlers read typed text as `a` on QWERTY | Dictating with a question's options focused picks option A, the annotation editor switches tool, and vim normal mode runs dictated text as commands |
| Esc is swallowed only while holding | After release it reaches the app, so in ev it can interrupt a running turn |
| Secure Input or sleep can eat the key release | The microphone stays open up to 300 s and the next Space is swallowed |
| Voice and dictation can run at once | Speech can reach both |
| Errors show as a brief capsule state, a cue and a menu bar line | A missing `codex login` is easy to miss |
| Cues ignore the viewer's Sounds switch | Turn dictation off to silence them |
| Focus moves within ev keep typing | The check compares process ids only |
| Enter right after release sends the partial text | The final text lands in the emptied box; without a tap, Option-Space types a non-breaking space |

While the capsule is visible, macOS counts it as a visible window, so with every
ev window closed a Dock click during those seconds does not reopen one. Fixing
that needs the window count to come from `ev-gui` rather than
`applicationShouldHandleReopen:hasVisibleWindows:`.

## Debugging and fixtures

```sh
ev-view dictation-preview                 # capsule states; no microphone or hotkey
make dictation-e2e                        # TextEdit and ev's composer; takes the desktop
```

| Variable | Effect |
| --- | --- |
| `EV_DICTATION_INPUT` | a PCM16 mono 24 kHz WAV replaces the microphone, e.g. `say -o fox.wav --data-format=LEI16@24000 "hello"` |
| `EV_DICTATION_DEBUG` | also log gestures, update kinds and lengths, `publish` to `render` delays, and tap delays |
| `EV_DICTATION_PREVIEW_STEADY` | with `dictation-preview`, show one second of quiet listening, then continuous synthetic peaks |
| `EV_VIEW_DICTATION` | `0` keeps the tap out of a debug build |

`dictation-preview` captures each state as it shows and asserts that the panel
never becomes key or main, ignores mouse events, and leaves the frontmost
application unchanged.

A process stopped under lldb can delay every keystroke in every app, including
keys typed into the debugger, and macOS may not disable the tap. Set
`EV_VIEW_DICTATION=0` for debug builds.

The state log is `~/Library/Logs/ev-dictation.log`. It records states, lengths,
gestures and delays, never transcript text. Tap delays are reported once per 500
keys as `tap delay n=500 p99=<ns> max=<ns>`, because a write per keystroke would
make every app wait on the log and would perturb the very latency it measures.

## Cues

Both chirps are original synthesized 100 ms tones: 24 kHz mono PCM16, peak
amplitude 0.035 (below -29 dBFS), with a squared-sine envelope. Start sweeps from
660 to 880 Hz; stop sweeps from 660 to 440 Hz. To reproduce their samples, for
`i` from 0 through 2399 use `t = i / 24000` and:

```text
round(32767 * 0.035 * sin(pi * i / 2399)^2
      * sin(2 * pi * (660 * t + (end_hz - 660) * t^2 / 0.2)))
```

Write these as little-endian signed 16-bit samples with a standard 44-byte WAV
header. The error cue is the viewer's own, copied into
`crates/ev-dictation/assets/`.

## Source

`hotkey` is the tap and the hold detector, `coordinator` runs one dictation at a
time, `typist` diffs and types, `config` holds ev's policy, `overlay` is the
mailbox and the panel, `menu_bar` the status item and cues, `permissions` the
grants, `log` the state log, and `sys` the raw FFI with its non-macOS stubs.
