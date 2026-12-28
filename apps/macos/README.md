# ev Assistant for macOS

A SwiftUI client for the assistants on this Mac. The ev server runs
the model and tools. See [Using ev Assistant](../../docs/macos.md)
for conversation, task and recovery examples.

## Build

Use macOS 26 or later and Xcode 26 or later with Swift 6.2. Select
the full Xcode installation. The app uses the macOS SDK, libcurl,
SwiftPM and `actool` to compile the [layered icon](https://developer.apple.com/icon-composer/).

Run these commands from the repository root.

```sh
make -C apps/macos app
codesign --verify --strict 'apps/macos/build/ev Assistant.app'
```

The result is an ad hoc signed Release build. The target installs
nothing. Use `CONFIGURATION=debug` for a debug build.

## Run

Start the [development server](../../README.md) in its own shell.
Use the same absolute `EV_STATE` path in a second shell. Then run

```sh
make -C apps/macos run
```

This starts a new app process with the selected state directory. Quit
it before replacing the bundle. Without `EV_STATE`, the app uses
`~/.local/state/ev/ev.sock`. The app never starts or stops the daemon.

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
