# ev Assistant for macOS

A SwiftUI client for the assistants on this Mac. The ev server runs
the model and tools. See [Using ev Assistant](../../docs/macos.md)
for conversation, task and recovery examples.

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

By default the tests use local fixtures and skip the live catalog
test. To include it, use a disposable server. This creates and edits
one named assistant, opens a chapter, checks control from two clients
and uploads a test image. It leaves the assistant on the server.

```sh
test -S "${EV_STATE:?set EV_STATE to the test state directory}/ev.sock" &&
    EV_MAC_TEST_SOCKET="$EV_STATE/ev.sock" make -C apps/macos test
```

## Source map

| Directory | Responsibility |
| --- | --- |
| [EvAssistant](Sources/EvAssistant) | Window, sidebar, composer, task panel and sheets. |
| [AssistantKit](Sources/AssistantKit) | Assistant selection, chapter history, command receipts and the outbox. |
| [LocalHTTP](Sources/LocalHTTP) | HTTP over a Unix socket, streaming callbacks and cancellation. |
| [EvKit](../ios/EvKit/Sources/EvKit) | Shared wire types, transcript and Markdown parsing. |
| [Tests](Tests/AssistantKitTests) | Scripted transport, replay, identity checks, write recovery and the live catalog test. |

[Notebook](Sources/AssistantKit/Notebook.swift) owns the selection and
drafts. A [follower](Sources/AssistantKit/Follow.swift) reads one
chapter. Its [journal](Sources/AssistantKit/Conversation.swift) applies
complete events in order before publishing a view. The UI can skip a
redraw without losing a record.

When changing a write, test both a refusal and a dropped reply. A
refusal can return the text to the editor. A dropped reply can leave
a committed write on the server. See [Delivery](Sources/AssistantKit/Delivery.swift)
and the [outbox](Sources/AssistantKit/Outbox.swift).
