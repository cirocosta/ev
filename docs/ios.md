# ev on iPhone and iPad

The app follows sessions on your ev servers. You can pick up a turn
from a terminal, attach a photo, answer a question or return to a
machine's assistant. The server runs the work.

## Build

Install Xcode with an iOS 26 or later SDK, a simulator runtime and
XcodeGen. Run these commands from the repository root.

```sh
make -C apps/ios project
xcrun simctl list devices available
open apps/ios/EvMobile.xcodeproj
```

Select the **EvMobile** scheme and a device. Run the app. To build
from a shell, use the name of an installed simulator.

```sh
make -C apps/ios build SIMULATOR='iPhone 18 Pro'
```

Edit [project.yml](../apps/ios/project.yml) and regenerate the project
when changing targets. On a phone, choose a signing team for EvMobile,
EvShare and EvWidget. Keep EvShare and the app in the same app group.

`make -C apps/ios mac` builds and opens the phone app with Mac Catalyst.
Use a phone to check pairing, interruptions and display timing.

## Pair a phone

This build requires [API 13](http-api.md#check-the-server). If the
versions differ, update the older app or server before you connect.

The phone needs a reachable network listener. A server with only a
Unix socket cannot accept the connection. Prefer a private tailnet.
The server speaks plain HTTP. Anyone with the server token and network
access can issue commands as the server user.

1. On the server machine, run `ev pair` in a private terminal. For a
   saved profile, run `ev pair --remote NAME`.
2. On the phone, choose **Add Machine** > **Scan a Pairing Code**.
3. Check the destination before connecting. A QR code can carry the
   server token. Keep it out of screenshots and logs.
4. Select the machine. Open its assistant or an existing session.
   Send a short question. Check the reply on the server with
   `ev show --answer assistant` or `ev show --answer ID`.

Use `ev pair --address HOST:PORT` if the server listens on a wildcard
address. Verify the address first. A scan can send the token there.
See [HTTP access](http-api.md#check-the-server) for the listener rules.

### Use a simulator

Start a fresh [test server](quickstart.md#start-a-test-server).
Replace `ev sessions --json` in the setup with this foreground command.

```sh
ev serve --listen 127.0.0.1:7448 --tailscale=false --mdns=false
```

Run the app once in Xcode, then stop it. With one booted simulator
and the same `EV_STATE` in another terminal, run the following.

```sh
SIMCTL_CHILD_EV_URL=http://127.0.0.1:7448 \
SIMCTL_CHILD_EV_TOKEN="$(cat "$EV_STATE/server-token")" \
    xcrun simctl launch booted dev.cirocosta.ev.mobile
```

These development settings apply to this launch. To open a specific
session, also set `SIMCTL_CHILD_EV_OPEN` to its full ID. A loopback
address on a physical phone points at the phone itself.

## Use Live Voice

Clear the draft and stop dictation. Open the plus menu in the composer
and choose **Live Voice**. The phone captures your audio.
The session server relays it to Codex and saves final lines in the
session. Use **End Live Voice** to disconnect. See the
[room protocol](voice-room-protocol.md) for the required provider
role and a test without audio.

## Follow a message

The [outbox](../apps/ios/EvMobile/SessionDetail/SessionOutbox.swift)
tracks each submission by ID. The feed can show the message before
the HTTP reply arrives. If the connection drops after Send, check the
outbox. Use **Retry** there to check the original operation. Typing
the text into a new message gives it a new ID.

An assistant can start another chapter while the old chapter still
has an unconfirmed input. **View newer messages** opens the successor.
**Show earlier messages** returns to the old chapter and its pending
input. Changing chapters must never move the pending send.

### Label a session

Open a regular session's details and tap **Labels**. Search the
server's labels or enter a pair such as `project=ev`. Choosing
`project=website` replaces the previous value of `project` and keeps
other keys. The [Mac app](macos.md#organize-sessions-and-assistants)
groups the same sessions by `project` by default.

### Reproduce a lost reply

Use a fresh fixture for each run. This example needs no ev server,
credentials or model. In one terminal, run the following.

```sh
python3 scripts/ios-chapter-outbox-fixture.py
```

In a second terminal, set `fixture` to the printed loopback URL and
`device` to an installed simulator's UDID. Run the single test.

```sh
TEST_RUNNER_EV_CHAPTER_FIXTURE="$fixture" \
xcodebuild test -project apps/ios/EvMobile.xcodeproj -scheme EvMobile \
    -destination "platform=iOS Simulator,id=$device" \
    -parallel-testing-enabled NO \
    -only-testing:EvMobileUITests/ChapterOutboxTests/testNewerChapterDoesNotReplaceUnsettledOriginal
```

The [test](../apps/ios/EvMobileUITests/ChapterOutboxTests.swift)
checks that the server saw one send to chapter A, none to B and no
retry during navigation. Check that it ran. A missing URL or a fixture
in another mode skips the test. Stop the fixture with Ctrl-C.

## Test a change

```sh
make -C apps/ios test
make -C apps/ios test-app SIMULATOR='iPhone 18 Pro'
```

The first command tests [EvKit](../apps/apple/EvKit) on the Mac via
`make -C apps/apple test`. The second runs the app's model tests on the
simulator. Neither requires a live server. Use `make -C apps/apple fmt`
and `make -C apps/apple lint` to apply the shared package's Swift 6.0
format and lint rules directly; the iOS targets also run these checks.

| Test | Setup |
| --- | --- |
| [Gallery](../apps/ios/EvMobileUITests/GalleryTests.swift) | Set `TEST_RUNNER_EV_GALLERY_VISUAL=1`. Limit screenshots with `TEST_RUNNER_EV_GALLERY_ONLY=plan,diff`. |
| [Flow](../apps/ios/EvMobileUITests/FlowTests.swift) | Give `xcodebuild test` a scratch server in `TEST_RUNNER_EV_URL`, a token in `TEST_RUNNER_EV_TOKEN` and an idle session ID in `TEST_RUNNER_EV_OPEN`. This sends prompts. |
| [Real work](../apps/ios/EvMobileUITests/RealWorkTests.swift) | Use the same URL and token and set `TEST_RUNNER_EV_REAL=1`. The model writes and runs code in a new session. |

Live tests can incur provider charges. Use a dedicated server and a
disposable working directory.

## Measure feed updates

[EvKit](../apps/apple/EvKit/Sources/EvKit/Transcript.swift) records
the earliest item changed by an event. A tool result can update a
much earlier call. [FeedProjection](../apps/ios/EvMobile/SessionDetail/FeedLines.swift)
keeps the prefix before a safe user-message boundary and rebuilds the
rest. [Projection tests](../apps/ios/EvMobileTests/ProjectionTests.swift)
compare the visible content with a full rebuild after each change.

Set `device` as above. Build in Release with test access to the app's
internal types. Keep the simulator and build settings fixed between runs.

```sh
TEST_RUNNER_EV_ROWS_COST=1 \
xcodebuild test -project apps/ios/EvMobile.xcodeproj -scheme EvMobile \
    -destination "platform=iOS Simulator,id=$device" \
    -configuration Release ENABLE_TESTABILITY=YES \
    -parallel-testing-enabled NO \
    '-only-testing:EvMobileTests/whatPublishingAStreamedTurnCosts(records:)'
```

Look for `ROWS 5000` and `ROWS 20000`. The
[diagnostic](../apps/ios/EvMobileTests/ManualDiagnostics.swift) applies
44 records to each history. `anew` builds every line. `kept` updates
the previous result. Both measure CPU work to prepare the rows.
Measure the displayed frames separately.

For a hang, profile a Release build on the affected phone with
Instruments. Record the stack and timeline. Enable `EV_HANG=1` for
a second run if you need the app's signposts and view state. Collect
its notes with `make -C apps/ios hang-report DEVICE="$device"` using
the phone's UDID. Omit `DEVICE` for the booted simulator. These notes
add overhead and contain no stack trace.

[Performance checks](../CONTRIBUTING.md#measure-performance-before-calling-it-faster) |
[Documentation](README.md)
