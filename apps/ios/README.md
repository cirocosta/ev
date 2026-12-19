# ev for iOS

A native SwiftUI client for an ev server. It lists the server's sessions,
follows a session's event stream live, and sends what a person sends:
prompts (steer or queue), image attachments, approval decisions, answers
to questions, and interrupts. It also keeps local state, including server
credentials, drafts, and pending operations for recovery.

This is an experimental app for iOS 26 or later. It connects to
[HTTP API](../../docs/http-api.md) version 9. Version alone does not
enable guarded sends: the server must advertise `session-inputs-v3`
and the session must report an incarnation. If the server lacks the
capability, keep the draft and upgrade the server. If an older session
still lacks an incarnation after upgrading, you can read it, but start
a new session to send. See [Recover input](../../docs/http-api-routes.md#recover-input).

## Layout

| Path | Contents |
| --- | --- |
| `EvKit/` | Swift package: wire types, the HTTP and NDJSON client, and the fold from events to feed rows. No UI; builds and tests on macOS. |
| `EvMobile/` | The app (iOS 26, SwiftUI, Liquid Glass), by feature: `App/` (entry, connection), `SessionList/`, `SessionDetail/`, `SharedUI/` (palette, status glyph). |
| `EvShare/` | The share extension: it saves the pictures shared to ev in the app group `group.dev.cirocosta.ev.mobile`, and the next time ev opens, New Session offers them in an unsent draft. |
| `EvWidget/` | The widget and Live Activity extension. |
| `EvMobileTests/` | Model tests that run in the app without a server. |
| `EvMobileUITests/` | UI tests that drive the app against a live server, and a driver an agent can operate step by step. |
| `project.yml` | [XcodeGen](https://github.com/yonaskolb/XcodeGen) spec. The `.xcodeproj` is generated and not checked in. |

## Build

You need Xcode 26 or later with an iOS simulator runtime, and XcodeGen
(`brew install xcodegen`).

```sh
cd apps/ios
xcodegen generate
open EvMobile.xcodeproj
```

Or build and test from the command line. Choose an installed simulator
from `xcrun simctl list devices available` and set its device ID:

```sh
SIMULATOR_ID='<device ID from the list>'
xcodebuild -project EvMobile.xcodeproj -scheme EvMobile \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" build
```

To run on a phone, choose your team under Signing & Capabilities.
If you use a different team or bundle identifier, sign the app and
both extensions, `EvShare` and `EvWidget`. The app and `EvShare`
need the same app group.

To run it in a window on the Mac:

```sh
make mac
```

This builds the same app for Mac Catalyst, signed to run locally, and
opens it. It is the phone's app in a window, not a Mac design: the layout
is the phone's, and scanning a pairing code is not there. It is useful at
a desk, and it is where the phrases for tool runs can be tried without a
phone: a simulator has no on-device model, a Mac with Apple Intelligence
on has one.

## Connect to a server

Run `ev pair` on the machine running the server, or
`ev pair --remote NAME` on a machine with a saved remote profile.
On your iPhone, choose **Add Machine > Scan a Pairing Code** or scan
with Camera. Treat the pairing code like a password: it may include
the server's bearer token. See [Remote work](../../docs/remote.md#remote-servers)
if the phone cannot reach the advertised address.

For manual setup, the app needs a TCP or tailnet listener; it cannot
open the Unix socket. On a trusted LAN, bind the server to an IP
your phone can reach with `ev serve --listen IP:7448`. Enter its URL
and the token from `${EV_STATE:-$HOME/.local/state/ev}/server-token`.
A same-owner Tailscale connection can leave the token empty. Plain
HTTP is unencrypted outside the tailnet; don't expose it to an
untrusted network.

For simulator development, start a server listening on
`127.0.0.1:7448` with `ev serve --listen 127.0.0.1:7448`. After
installing the app and booting a simulator, run:

```sh
token="$(cat "${EV_STATE:-$HOME/.local/state/ev}/server-token")"
SIMCTL_CHILD_EV_URL=http://127.0.0.1:7448 SIMCTL_CHILD_EV_TOKEN="$token" \
  xcrun simctl launch booted dev.cirocosta.ev.mobile
```

Set `SIMCTL_CHILD_EV_OPEN` to a session ID to open it at launch.

## Recover a start

If an unfinished start has saved words or photos that differ from the
current draft, New Session offers **Resume** to retry the saved message,
or **Use Draft** to choose the current draft and then tap **Start**. An
empty draft takes the saved words and photos for editing. A pending photo
start is offered only on its original server pairing.

After a relaunch, opening a session may show a **Recovered message**.
Tap **Review** to inspect it and choose **Send** or **Discard**. When the
app lacks proof of the original session or Plan setup, **Copy to draft**
replaces Send. The original stays saved until discarded. The app recognizes
messages already accepted into the same session's journal.

## Format, lint, and check

The code follows [SwiftFormat](https://github.com/nicklockwood/SwiftFormat)
(0.64.4 or later) and [SwiftLint](https://github.com/realm/SwiftLint), with
the settings in `.swiftformat` and `.swiftlint.yml`
(`brew install swiftformat swiftlint`):

```sh
cd apps/ios
make fmt     # format and apply safe lint fixes
make lint    # what review expects: no formatting changes, no warnings
make check SIMULATOR='installed simulator name'  # lint, EvKit, app model tests
```

## Test

```sh
cd apps/ios/EvKit && swift test
```

The EvKit tests decode every recorded session log in
`crates/ev-protocol/tests/fixtures` and fold them into feeds. The [session protocol models](../../specs/sessions)
check the retry, reconnect, control and archive boundaries against delayed
responses and competing clients.

Without a server, the UI tests run fixtures only. `GalleryTests` opens
each gallery section once and checks that the section shows itself. The
visual matrix runs only when you ask for it: every section in light,
dark and large type, with screenshots kept in the result.

```sh
TEST_RUNNER_EV_GALLERY_VISUAL=1 TEST_RUNNER_EV_GALLERY_ONLY=plan,diff \
xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" \
  -only-testing:EvMobileUITests/GalleryTests
```

Leave out `TEST_RUNNER_EV_GALLERY_ONLY` to capture every section.

The tests against a server skip unless you point them at one. Both of
these spend model tokens:

- `FlowTests` approves the waiting call of the session `EV_OPEN` and
  sends one follow-up.
- `RealWorkTests` runs only with `EV_REAL` set. It starts a session from
  the home page in a folder of its own, which the server makes, asks for
  code, approves its calls, answers a question, and interrupts a turn.
  The model writes and runs code in that folder.

```sh
TEST_RUNNER_EV_URL=http://127.0.0.1:7448 TEST_RUNNER_EV_TOKEN="$token" \
TEST_RUNNER_EV_REAL=1 \
xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" \
  -only-testing:EvMobileUITests/RealWorkTests
```

## Walk through a session

`DriverTests` lets a person or an agent operate the app one step at a time,
which replaces a scripted walkthrough. It reads commands from
`in/<n>.cmd` in a drive directory, in order from 1, and writes each result
to `out/<n>.txt`. `DriverTests.swift` lists every operation.

Use a new, empty drive directory for every walkthrough. The driver starts
reading command 1 at once and never deletes a command, so an old
directory replays the last run's commands, its prompt included.

```sh
drive=$(mktemp -d)
mkdir "$drive/in"
TEST_RUNNER_EV_URL=http://127.0.0.1:7448 TEST_RUNNER_EV_TOKEN="$token" \
TEST_RUNNER_EV_DRIVE="$drive" \
xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" \
  -only-testing:EvMobileUITests/DriverTests &
```

Wait for `out/0.txt` (it says `ready`). Then send each command and wait for
its result before the next. Write each command to a temporary name and
rename it, so the driver never reads half a command:

```sh
send() {
  # the next number, from the commands already written.
  n=$(( $(ls "$drive/in" | grep -c '\.cmd$') + 1 ))
  printf '%s\n' "$1" > "$drive/in/$n.tmp" && mv "$drive/in/$n.tmp" "$drive/in/$n.cmd"
  until [ -f "$drive/out/$n.txt" ]; do sleep 0.25; done
  cat "$drive/out/$n.txt"
}
until [ -f "$drive/out/0.txt" ]; do sleep 0.25; done
```

To start a session with a model and follow it:

```sh
send "shot home"
send "id model-picker"
send "tap gpt-6.2-sol"
send "type Reply with the single word ok."
send "button Start"
send "wait idle"
send "shot end"
send "quit"
```

`id model-picker` opens the model menu on the new-session page. To start in a
repository, add `id repository-chip` to open the repository sheet, `tap`
a recent by its label (or `field repository-url` and `id repository-add`),
then `id repository-done`. `quit` ends the test; without it the driver waits
for commands for hours. The walkthrough sends a real prompt and spends
model tokens.

## When the app stops responding

The app does not watch its own main thread: Instruments does, from
outside it, on a phone, with a Release build.

- A hang you can reproduce while attached: profile with the **Hangs** and
  **Time Profiler** instruments. A busy main thread shows its stack in the
  hang's interval; for one that is blocked, waiting on a lock or on I/O,
  add **Thread State Trace**, which shows what it waited for.
- A hang met away from the Mac: the system's own diagnostics
  ([MetricKit](https://developer.apple.com/documentation/MetricKit), and
  the hang reports in Xcode's Organizer) carry the stack, later.

A stack inside SwiftUI's layout says where the thread is, not why. For
the why, launch with `EV_HANG=1`: the app then notes which values its
session page was evaluated with and what a measurement set. Each note is
a signpost, which Instruments lays on the timeline beside the hang (the
Points of Interest track), and the last notes are written to a file in
the app's container when the app records something rare, such as a sent
message that moves:

```sh
make hang-report                 # the booted simulator
make hang-report DEVICE='<phone UDID>'
```

The notes are off without `EV_HANG`, and cost a string and a short lock
each with it, so compare frame times with them off. A view that feeds a
measurement back into layout should note it with `HangWatch.note`.

## Questions that don't block

When a session asks with `ask_async` ([nonblocking questions](../../docs/http-api-routes.md#nonblocking-session-questions)),
the question is a card in the feed, and the turn keeps working. Reply
answers it from a sheet; Later folds it to a line and answers nothing.
A count beside the title shows how many cards wait and brings the first
into view. The card's state comes from the journal: Reply queued,
Answered, Delivery interrupted (with Resume), or Closed. Each Reply,
Resume or Close is kept on disk with its operation id before it is
sent, so a lost reply or a relaunch sends the same operation again and
gets the first receipt back.

## GitHub

When a server is configured for GitHub ([GitHub](../../docs/github.md)),
the library lists its repositories. From one, page through issues and
pull requests, read the discussion, comment, reply to a review thread,
edit, close or reopen, and follow a failed check to its job's attempt and
log. Pasting a pull request's address in the repository sheet, or
**Start Session** on its page, starts a session with it as the input.
On an issue, **Actions → Plan a fix** opens New Session with the
repository selected and an editable draft. A first line of `/plan`
enables Plan mode when you tap **Start**.
Drafts and the id of a write in flight are kept on disk, so a lost reply
or a relaunch observes the write instead of sending it again.

Run the base `GitHubTests` fixture cases against a fake GitHub service.
Start the fixture in one terminal:

```sh
python3 ../../scripts/github-fixture.py --port 7470 --slow 4 --lag 8 --drop
```

In another terminal, start a scratch ev server with a TCP listener at
`127.0.0.1:7462`. In that server's `$EV_HOME/github.json`, set:

```json
{"token":"fixture","repositories":["fixture/app"],"api_url":"http://127.0.0.1:7470"}
```

Use the scratch ev server's bearer token for the tests, not the fake
GitHub token above:

```sh
fixture_token="$(cat "${EV_STATE:-$HOME/.local/state/ev}/server-token")"
TEST_RUNNER_EV_GITHUB_FIXTURE="http://127.0.0.1:7462,$fixture_token" \
xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" \
  -only-testing:EvMobileUITests/GitHubTests
```

## Not yet

Documents, file browsing, the terminal, and child sessions' own feeds.
The server's list of machines (`/v1/machines`) answers only on the Unix
socket, so the app finds servers on its own: over Bonjour on the same
network, by the announcements servers send their owner's phone on a
tailnet, from a pairing code, or by searching the ports of a machine
named by hand.
