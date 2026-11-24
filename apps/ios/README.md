# ev for iOS

A native SwiftUI client for an ev server. It lists the server's sessions,
follows a session's event stream live, and sends what a person sends:
prompts (steer or queue), image attachments, approval decisions, answers
to questions, and interrupts. It holds no state of its own beyond the
server address and token.

This is an experiment. It speaks [HTTP API](../../docs/http-api.md)
version 9 and refuses other versions.

## Layout

| Path | Contents |
| --- | --- |
| `EvKit/` | Swift package: wire types, the HTTP and NDJSON client, and the fold from events to feed rows. No UI; builds and tests on macOS. |
| `EvMobile/` | The app (iOS 26, SwiftUI, Liquid Glass), by feature: `App/` (entry, connection), `SessionList/`, `SessionDetail/`, `SharedUI/` (palette, status glyph). |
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

Or from the command line:

```sh
xcodebuild -project EvMobile.xcodeproj -scheme EvMobile \
  -destination 'platform=iOS Simulator,name=iPhone 18 Pro' build
```

To run on a phone, open the project in Xcode, select the `EvMobile`
target, and choose your team under Signing & Capabilities.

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

The app needs a TCP or tailnet listener; it cannot open the server's Unix
socket. On the machine that runs ev:

```sh
ev serve --listen 0.0.0.0:7448
cat ~/.local/state/ev/server-token
```

Enter `http://<machine>:7448` and the token in the app. Over Tailscale,
use the machine's tailnet address (port 7448 to 7457) and leave the
token empty: the server admits devices of the same owner.

**The token grants full use of the server's account.** The server speaks
plain HTTP, so use it on a trusted network or over Tailscale.

For development, the app also reads `EV_URL`, `EV_TOKEN`, and `EV_OPEN`
(a session id to open at launch) from its environment:

```sh
SIMCTL_CHILD_EV_URL=http://127.0.0.1:7448 SIMCTL_CHILD_EV_TOKEN="$token" \
  xcrun simctl launch booted dev.cirocosta.ev.mobile
```

## Format, lint, and check

The code follows [SwiftFormat](https://github.com/nicklockwood/SwiftFormat)
(0.64.4 or later) and [SwiftLint](https://github.com/realm/SwiftLint), with
the settings in `.swiftformat` and `.swiftlint.yml`
(`brew install swiftformat swiftlint`):

```sh
cd apps/ios
make fmt     # format and apply safe lint fixes
make lint    # what review expects: no formatting changes, no warnings
make check   # lint, EvKit tests, and the app model tests
```

## Test

```sh
cd apps/ios/EvKit && swift test
```

The EvKit tests decode every recorded session log in
`crates/ev-protocol/tests/fixtures` and fold them into feeds.

The UI tests skip unless you point them at a server. Both spend model
tokens:

- `FlowTests` approves the waiting call of the session `EV_OPEN` and
  sends one follow-up.
- `RealWorkTests` creates a session in `EV_REAL_DIR`, asks for code,
  approves its calls, answers a question, and interrupts a turn. Use an
  empty scratch directory: the model writes and runs code there.

```sh
TEST_RUNNER_EV_URL=http://127.0.0.1:7448 TEST_RUNNER_EV_TOKEN="$token" \
TEST_RUNNER_EV_REAL_DIR=/tmp/ev-ios-real \
xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile \
  -destination 'platform=iOS Simulator,name=iPhone 18 Pro' \
  -only-testing:EvMobileUITests/RealWorkTests
```

## When the app stops responding

Debug builds watch their own main thread. When it has not run for three
seconds, its call stack and the app's last notes (what the session page
was evaluated with, what a measurement set) are appended to a file in the
app's container:

```sh
make hang-report                 # the booted simulator
make hang-report DEVICE=<udid>   # a phone
```

A stack inside SwiftUI's layout says where the thread is, not why; the
notes show which values kept changing. A view that feeds a measurement
back into layout should note it with `HangWatch.note`.

## GitHub

When a server is configured for GitHub ([GitHub](../../docs/github.md)),
the library lists its repositories. From one, page through issues and
pull requests, read the discussion, comment, reply to a review thread,
edit, close or reopen, and follow a failed check to its job's attempt and
log. Pasting a pull request's address in the repository sheet, or
**Start Session** on its page, starts a session with it as the input.
Drafts and the id of a write in flight are kept on disk, so a lost reply
or a relaunch observes the write instead of sending it again.

`GitHubTests` drive these pages; each skips without its server:

```sh
python3 ../../scripts/github-fixture.py --port 7470 --slow 4 --lag 8 --drop
# an ev server whose github.json points api_url at http://127.0.0.1:7470
TEST_RUNNER_EV_GITHUB_FIXTURE="http://127.0.0.1:7462,$token" \
xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile \
  -destination 'platform=iOS Simulator,name=iPhone 18 Pro' \
  -only-testing:EvMobileUITests/GitHubTests
```

## Not yet

Forks, Plan mode, goals, documents, file browsing, the terminal, and
child sessions' own feeds. Server discovery (`/v1/machines`) answers only
on the Unix socket, so the address is entered by hand.
