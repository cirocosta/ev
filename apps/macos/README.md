# ev Assistant for macOS

A SwiftUI client for the assistants on this Mac. The ev server runs
the model and tools. See [Using ev Assistant](../../docs/macos.md)
for conversation, [dictation](../../docs/macos.md#dictate-a-draft)
and [Live Voice](../../docs/macos.md#talk-to-the-assistant) examples.

## Build

Use macOS 26 or later and Xcode 26 or later with Swift 6.2. Select
the full Xcode installation. The app uses SwiftPM, the macOS SDK
and libcurl. It shares [the wave icon](../../packaging/macos/ev.svg)
with Desk.

Run these commands from the repository root.

```sh
make -C apps/macos app
codesign --verify --strict 'apps/macos/build/ev Assistant.app'
```

The target builds a Release app and installs nothing. It reuses the
local ev signing identity when available. On a Mac without one, it
signs ad hoc and macOS may ask for microphone access after each build.
Use `SIGN_IDENTITY=-` to force ad hoc signing or `CONFIGURATION=debug`
for a debug build.

## Run

If ev is running on this Mac, build and open the app from the repository
root. Use the same `EV_STATE` as the daemon.

```sh
make -C apps/macos run
```

To open an existing build, run

```sh
open -n --env "EV_STATE=${EV_STATE:-}" 'apps/macos/build/ev Assistant.app'
```

Choose **Default**. Click **Start Conversation** if prompted. Type a
message and press Return. This uses the same assistant as `ev assistant`.
Quit the app before replacing its bundle.

The app never starts or stops the daemon. Without `EV_STATE`, it reads
`~/.local/state/ev/ev.sock`. To try a branch in isolation, start a
[development server](../../CONTRIBUTING.md#run-a-branch-without-disturbing-an-installation)
in a separate shell. Set `EV_STATE` to its absolute state directory
before opening the app.

## Test

```sh
make -C apps/macos test
make -C apps/macos lint
```

Lint uses SwiftFormat and SwiftLint. Set `SWIFTFORMAT` to point to
the [repository version](../../CONTRIBUTING.md#check-platform-specific-code).

The default suite uses local fixtures. Set `EV_MAC_TEST_SOCKET` to
include the daemon tests. Use a disposable server. The tests create
named assistants, open chapters, check control from two clients,
upload a test image and reserve and release a voice room. They leave
the assistants on the server. They never attach a microphone.

```sh
test -S "${EV_STATE:?set EV_STATE to the test state directory}/ev.sock" &&
    EV_MAC_TEST_SOCKET="$EV_STATE/ev.sock" make -C apps/macos test
```

### Replay a call without a microphone

Use an open, idle assistant on the test server. Keep the draft empty.
Run the debug app with the built-in recording.

```sh
make -C apps/macos app CONFIGURATION=debug
open -n --env EV_ROOM_DEMO=1 --env "EV_STATE=${EV_STATE:-}" \
    'apps/macos/build/ev Assistant.app'
```

1. Press Shift-Cmd-D. Check that words appear. Press Esc to discard
   them. Repeat and press Shift-Cmd-D again to keep them in the
   draft. Undo the insertion.
2. Press Ctrl-Cmd-V. Switch apps while the assistant speaks. Use the
   menu bar microphone to mute. Return to ev and check that the call
   is still muted.
3. End the call. Check that the menu bar microphone disappears and the
   composer takes focus. Start another call without opening a menu.

Only the voice controls use fixtures. The app still reads the server
and Return still sends a real message. Release builds ignore
`EV_ROOM_DEMO`.

### Check a real device

Quit the debug app. Run `make -C apps/macos run` from the repository
root to build and open the Release app.
Use a test assistant with [Realtime enabled](../../docs/macos.md#talk-to-the-assistant).
This sends microphone audio to the configured provider.

Check the selected input, speaker output, mute, interruption and a
second call. While muted, confirm the assistant hears no new words.
Lock and unlock the Mac during a call. Check that capture stopped and
stays off on return. Repeat for sleep and Quit. Use the macOS
microphone indicator to check release. A replay cannot verify any of
these device checks.

## Source map

| Directory | Responsibility |
| --- | --- |
| [EvAssistant](Sources/EvAssistant) | Window, sidebar, composer, task panel and sheets. |
| [AssistantKit](Sources/AssistantKit) | Assistant selection, chapter history, command receipts and the outbox. |
| [LocalHTTP](Sources/LocalHTTP) | HTTP over a Unix socket, streaming callbacks and cancellation. |
| [EvKit](../ios/EvKit/Sources/EvKit) | Shared wire types, transcript and Markdown parsing. |
| [EvVoice](../ios/EvKit/Sources/EvVoice) | Shared call lifecycle, caption updates, mute and interruption. |
| [Tests](Tests/AssistantKitTests) | Scripted transport, replay, identity checks, write recovery and daemon tests. |

[Notebook](Sources/AssistantKit/Notebook.swift) owns the selection and
drafts. A [follower](Sources/AssistantKit/Follow.swift) reads one
chapter. Its [journal](Sources/AssistantKit/Conversation.swift) applies
complete events in order before publishing a view. The UI can skip a
redraw without losing a record.

[VoiceController](Sources/EvAssistant/VoiceController.swift) owns
dictation and the window's live call. [LocalRoom](Sources/AssistantKit/LocalRoom.swift)
binds admission, control and release to one chapter. [RoomMedia](Sources/AssistantKit/RoomMedia.swift)
uses a WebSocket on the local Unix socket for audio. The server
connects to the provider. See the [room protocol](../../docs/voice-room-protocol.md).

When changing a write, test both a refusal and a dropped reply. A
refusal can return the text to the editor. A dropped reply can leave
a committed write on the server. See [Delivery](Sources/AssistantKit/Delivery.swift)
and the [outbox](Sources/AssistantKit/Outbox.swift).
