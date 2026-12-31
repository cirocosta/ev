# ev Assistant for macOS

A SwiftUI client for sessions and assistants on this Mac. The ev server runs
the model and tools. See [Using ev Assistant](../../docs/macos.md)
for [organizing conversations](../../docs/macos.md#organize-sessions-and-assistants),
[workspace browsing](../../docs/macos.md#explore-the-workspace),
[model selection](../../docs/macos.md#choose-the-model-and-effort),
[composer dictation](../../docs/macos.md#dictate-a-draft),
[Dictate Anywhere](../../docs/macos.md#dictate-into-another-app)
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
sessions and named assistants, edit labels, open chapters, check control from two clients,
change a model, read and update a test file, upload a test image and
reserve and release a voice room.
The model test needs a second model on the default provider. It checks
the saved choice without sending a prompt. The tests also check
dictation setup without sending audio. Use a server from this checkout.
The tests leave the sessions and assistants on the server. They never attach a microphone.

```sh
test -S "${EV_STATE:?set EV_STATE to the test state directory}/ev.sock" &&
    EV_MAC_TEST_SOCKET="$EV_STATE/ev.sock" make -C apps/macos test
```

### Check a long draft

Use an empty draft in a test assistant. Make the window narrow enough
that opening a sidebar wraps each numbered line. This command replaces
the clipboard.

```sh
{
    jot -w 'Line %d. Keep this thought in view as it wraps and the window changes size.' 40
    printf 'One last thing.'
} | pbcopy
```

On a MacBook, use Fn-Up for Page Up and Fn-Down for Page Down.

1. Paste with Cmd-V. Click in line 37. Press Cmd-B twice, then Cmd-R
   twice. Check that the caret stays on screen and the text stays
   visible throughout.
2. Press Cmd-Down, then Page Up twice. Note the first full line.
   Toggle each sidebar again. Check that the same text stays near
   the top.
3. Click in a visible line. Press Page Down until you see "One last
   thing." Toggle the sidebars. The last line should stay in view.
4. Press Cmd-A, then Delete to clear the draft.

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
2. Press Ctrl-Cmd-V. Leave part of the call window visible and switch
   apps. The waveform should keep moving while the assistant speaks.
3. Minimize the window. The waveform stops drawing. Check the menu
   bar for the active call, **Mute** and **End Live Voice**. Click
   **Mute**. Restore the window. Both the menu and the window should
   offer **Unmute**. The menu should say **Muted** even during speech.
4. Minimize again. Click **End Live Voice** in the menu bar. The
   microphone item should disappear. Restore the window. Check that
   the composer is back and the call stays off. Start a second call
   with Ctrl-Cmd-V.

Only the voice controls use fixtures. The app still reads the server
and Return still sends a real message. Release builds ignore
`EV_ROOM_DEMO`.

### Check Dictate Anywhere

With the same debug replay running, enable **Voice > Dictate Anywhere**.
The replay uses the real shortcut and requires both permissions. It
supplies sample words without opening the microphone. Use a disposable
document in TextEdit. The text edits are real.

1. Select a word and hold left Option-Space. Check that the preview
   stays clear of the line, the selection stays intact and TextEdit
   keeps focus. Press Esc. The selection should remain unchanged.
2. Repeat and release Space. Only the final sentence should replace
   the selection. Try releasing Option first, then dictating at the
   end of the document. Check that neither key inserts an extra space.
3. In ev Assistant, type a short draft and select one word. Hold left
   Option-Space and release it. Check that only the selected word changes.
   Press Cmd-Z once. The draft should match the original. Leave it unsent.
4. Move the cursor during a hold. Then switch apps during another hold.
   Neither should insert text. Disable the switch and check that
   Option-Space reaches the editor.

To check the audio hardware separately, grant microphone access to
the test process first. This test opens the default microphone twice
for about 600 ms each. It counts packets in memory and checks that
Core Audio stops input on finish and cancellation.

```sh
EV_MAC_TEST_MICROPHONE=1 swift test --package-path apps/macos --filter 'local.*microphone.*release'
```

### Check a real device

Quit the debug app. Run `make -C apps/macos run` from the repository
root to build and open the Release app.
Use a test assistant with [Realtime enabled](../../docs/macos.md#talk-to-the-assistant).
This sends microphone audio to the configured provider.

Leave Siri and macOS Dictation off. [Dictate a draft](../../docs/macos.md#dictate-a-draft)
with the microphone button and Shift-Cmd-D. Check that the microphone
indicator clears on release. Cancel during transcription and check
that the draft stays unchanged. Finish another recording and switch
apps while **Transcribing** is visible. Return to ev. Check that the
text appears at the cursor and Cmd-Z removes it.

Check the selected input, speaker output and interruption. Repeat
steps 2 to 4 above. Watch the macOS microphone indicator separately
from the ev menu item. While muted, confirm the assistant hears no
new words, including after you restore the window. End the call
from the menu bar. Check that macOS releases the microphone and
that restoring the window leaves it off.

Lock and unlock the Mac during a call. Check that capture stops and
stays off on return. Repeat for sleep and Quit. A replay cannot
verify these device checks.

### Check the first scroll

Launch the Release app and open a long conversation with lists,
short replies and a wide code block. Start at the last message.
If **Latest** appears, click it. Record the window at the display
refresh rate if you can.

1. Scroll toward older messages for several screens in one gesture.
   Follow a line of text. It should move in one direction throughout.
   Repeat with the pointer over code. A sideways gesture should pan
   a wide block.
2. Scroll back to the end. Keep going, then lift your fingers. The
   last message should settle once. Check for a second jump after
   it stops.
3. Read an older message. Press Cmd-B twice, then Cmd-R twice.
   Check that each pair returns you to the same line.

Review the first pass frame by frame. A line can jump back for one
frame and still finish in the right place. Relaunch before repeating
the first pass. The app remembers row heights it has measured.

### Check the workspace

Open an assistant with a test project and a server from this checkout.
Ask for a review of a file with line references. Leave a draft in the
composer and scroll back while the response is still arriving.

1. Open a citation, then click **Show in Files**. Check that the
   navigator reveals the file and the same lines stay selected.
2. Use Cmd-P to open a long file at a line number. Scroll and toggle
   wrapping. Change another line on disk. Check that the current line
   stays in view when the preview updates.
3. Have the assistant edit a test file. Open Changes with Cmd-2,
   select added lines and switch to Source. **Ask About Lines** must
   keep the existing draft and wait for Send.
4. Detach the window and choose a different assistant in chat. Check
   that the old reader closes and its references stay in the old draft.

## Source map

| Directory | Responsibility |
| --- | --- |
| [EvAssistant](Sources/EvAssistant) | Window, sidebar, composer, task panel and sheets. |
| [AssistantKit](Sources/AssistantKit) | Assistant selection, chapter history, command receipts and the outbox. |
| [LocalHTTP](Sources/LocalHTTP) | HTTP over a Unix socket, streaming callbacks and cancellation. |
| [EvKit](../apple/EvKit/Sources/EvKit) | Shared wire types, transcript and Markdown parsing. |
| [EvVoice](../apple/EvKit/Sources/EvVoice) | Shared call lifecycle, caption updates, mute and interruption. |
| [Tests](Tests/AssistantKitTests) | Scripted transport, replay, identity checks, write recovery and daemon tests. |

[Catalog](Sources/AssistantKit/Catalog.swift) combines assistant profiles
and sessions. It orders active and archived sessions once for both the
[sidebar](Sources/EvAssistant/ConversationList.swift) and
[Quick Switch](Sources/EvAssistant/QuickSwitch.swift). The sidebar
groups assistants and sessions by label.
[Label edits](Sources/AssistantKit/ConversationWrites.swift)
check the revision that the user saw, including on Undo.

[Notebook](Sources/AssistantKit/Notebook.swift) owns the selection and
drafts. [Page](Sources/AssistantKit/Page.swift) tracks the connection
and model receipts for one chapter. During a reconnect it can show the
last live view. Writes wait for the next live frame to confirm control.

The [follower](Sources/AssistantKit/Follow.swift) reads one session or
assistant chapter. Its [journal](Sources/AssistantKit/Conversation.swift)
applies every event in order, even if the UI skips a redraw. The thread
observes the full snapshot. Bind window controls to the individual page
properties they need to avoid redrawing them on every text delta.
[ActivityOutline](Sources/EvAssistant/ActivityOutline.swift)
indexes only expanded groups to map messages to table rows.

[Workspace](Sources/EvAssistant/WorkspaceWindow.swift) binds both
windows to the current chapter. [WorkspaceFiles](Sources/AssistantKit/WorkspaceFiles.swift)
checks the server and sends the expected root and incarnation on each
request. [SourceLines](Sources/AssistantKit/SourceLines.swift) indexes
text and diff hunks off the main actor. The [reader](Sources/EvAssistant/SourceReader.swift)
draws visible rows and restores the top line separately for source and diff.
[Reading history](Sources/EvAssistant/ReadingPositions.swift) keeps up to
20 conversation positions and 40 document positions per window.

The [model picker](Sources/EvAssistant/ModelPicker.swift) reads the
available models from `/v1/models`. The chapter journal supplies the
current choice. After a `settings.change` command, the app checks the
result when the journal reaches the sequence number on the receipt.
If the reply is lost, the app keeps reading without resending the command.

[VoiceController](Sources/EvAssistant/VoiceController.swift) owns
dictation and the window's live call. [DictationStream](Sources/AssistantKit/DictationStream.swift)
sends PCM to the [local dictation socket](../../docs/dictation.md#local-socket).
Only the confirmed text can edit the draft.
[DictateAnywhere](Sources/EvAssistant/DictateAnywhere.swift) owns the
optional global shortcut. Each [hold](Sources/EvAssistant/DictationHold.swift)
uses the same recognizer and checks the [focused field](Sources/EvAssistant/FocusedText.swift)
again before inserting text. Accessibility can call our editor
synchronously, so local fields use the main actor. A separate serial
queue handles calls to other apps.
[LocalRoom](Sources/AssistantKit/LocalRoom.swift)
binds admission, control and release to one chapter. [RoomMedia](Sources/AssistantKit/RoomMedia.swift)
uses a WebSocket on the local Unix socket for audio. The server
connects to the provider. See the [room protocol](../../docs/voice-room-protocol.md).

When changing a write, test both a refusal and a dropped reply. A
refusal can return the text to the editor. A dropped reply can leave
a committed write on the server. See [Delivery](Sources/AssistantKit/Delivery.swift)
and the [outbox](Sources/AssistantKit/Outbox.swift).
