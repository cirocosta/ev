# ev for iOS

The experimental native SwiftUI app (iOS 26 or later) connects to an ev
server. It lists and follows sessions live and sends prompts, image
attachments, approval decisions, answers, and interrupts. Credentials,
drafts, and operations awaiting a receipt are kept on the device.

## Build and run

From the repository root, with Xcode 26 or later, an iOS simulator
runtime, and XcodeGen (`brew install xcodegen`):

```sh
cd apps/ios
make project
open EvMobile.xcodeproj
```

The generated project is not checked in. To build from the shell, choose
an available device using `xcrun simctl list devices available`:

```sh
SIMULATOR_ID='<device ID from the list>'
xcodebuild -project EvMobile.xcodeproj -scheme EvMobile \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" build
```

For a phone, choose a signing team in Xcode. Sign the app and both
extensions (`EvShare` and `EvWidget`); the app and `EvShare` share the
same app group (`group.dev.cirocosta.ev.mobile` by default). The
[project spec](../apps/ios/project.yml) defines the targets and entitlements.

Run `make mac` from `apps/ios` for Mac Catalyst. This runs the phone UI
in a window, without QR scanning. A supported Mac with Apple Intelligence
enabled can exercise on-device tool-run phrasing; the simulator has no
on-device model. Catalyst and simulator checks do not verify real-device
pairing, interruptions, or frame pacing.

## Pair with a server

Run `ev pair` on the server machine, or `ev pair --remote NAME` on a
machine with a saved remote profile. On iPhone, use **Add Machine >
Scan a Pairing Code** or scan with Camera. Treat the QR code as a
password: it can contain the server's bearer token. For reachability
and remote profiles, see [Remote servers](remote.md#run-and-connect-to-a-server).

For manual setup, use a TCP or tailnet listener; iOS cannot open the
Unix socket. On a trusted LAN, run `ev serve --listen IP:7448` and
enter a URL your phone can reach and the token from
`${EV_STATE:-$HOME/.local/state/ev}/server-token`. Same-owner Tailscale
connections can leave the token empty. Do not expose plain HTTP to an
untrusted network.

For development, start `ev serve --listen 127.0.0.1:7448`. With the
app installed in a booted simulator:

```sh
token="$(cat "${EV_STATE:-$HOME/.local/state/ev}/server-token")"
SIMCTL_CHILD_EV_URL=http://127.0.0.1:7448 SIMCTL_CHILD_EV_TOKEN="$token" \
  xcrun simctl launch booted dev.cirocosta.ev.mobile
```

Set `SIMCTL_CHILD_EV_OPEN` to a session ID to open it at launch.

## Talk to a machine's assistant

Each paired server that keeps an [assistant](sessions.md#the-assistant) has
one row above the sessions in **All Sessions**, and on its machine's own
list. The row names the machine when you have more than one. The first tap
creates the conversation; later taps go on in it, on any device. It has no
**Archive** action, and the search does not look at it. Before the first
message, the assistant offers example requests. Tapping one fills an empty
composer without sending it.

**Schedules** in a session's menu lists its [timers and
tickers](sessions.md): when each runs next, or that it waits until the
session is idle, and what came of its latest run. Pause or resume a ticker,
or cancel the runs to come of either. Delete removes one that has ended and
its history. If the list could not load, open **Schedules** and retry. If
you see **This schedule changed**, check the refreshed row before choosing
an action again. The app does not retry the change. Ask in the session to
set up a new schedule.

A long conversation goes on in a new chapter, which starts empty. **Show
earlier messages** at its top opens the one before. If another client starts
the chapter while you type here, the page moves with your text. If you only
read, the page stays, and **Continue conversation** goes to the new chapter.
A message that was not delivered, a photo, or a Plan or Goal draft stays on
its chapter: **View newer messages** opens the new one, and back returns.

## Labels

Labels group sessions, as in [Desk](desk.md). A session's row and header show
its labels in place of its repository. Library lists each label with its
sessions, and **Unlabeled** for the rest. Two labels can share a name, as one
older project on two machines does: Library then names their machine.

To change labels, tap the session's title and then **Labels**. Pick one that
other sessions on that machine use, or type a name to create one. Changing
labels starts no turn. If another client changed them meanwhile, nothing is
overwritten: the sheet shows the labels as they are now with your changes, and
you save again. If the result is unknown, **Save** sends the same change again.

**Labels** on the New Session page chooses them before the start. New Session
from a label's list begins with that label. Retry with the same choices to
send the original request again. Different labels can start a separate
session, so if the first result is unknown, check the session list before
changing them. If the app cannot verify the changed labels, reconnect the
original machine or restore the original selection.

A machine needs the `session-labels-v1` capability. On an older server,
sessions show no labels and have no **Labels** row, and a start with labels is
refused before it is sent.

## Send and recover safely

The app uses [HTTP API](http-api.md) version 11. Guarded sends also
require the `session-inputs-v3` capability and a session incarnation.
If the capability is missing, keep the draft and upgrade the server.
If an older session still lacks an incarnation, it remains readable;
start a new session to send. See [Recover input](http-api-routes.md#recover-input).

- In New Session, when the recovered start differs from the current
  draft, **Resume** retries the saved words and photos; **Use Draft**
  keeps the current draft for **Start**. An empty draft takes the saved
  contents for editing. A pending start with photos is offered only
  on its original pairing.
- Within a session, **Recovered message > Review** lets you send or
  discard the saved message. If the app cannot prove the original
  session or Plan setup, it offers **Copy to draft** instead of **Send**.
  The saved original remains until discarded. Already accepted
  messages are recognized in the same session journal.
- An [asynchronous question](http-api-routes.md#nonblocking-session-questions)
  does not stop the turn. **Reply** answers it; **Later** folds the
  card without answering. Reply, Resume and Close are saved with their
  operation IDs before sending, so recovery asks for the same receipt.

## Other workflows

- **Linked sessions:** tap the session title to open Session Details.
  Running workers appear first, followed by waiting and unknown status;
  expand **Finished** for completed children. The running count covers
  only recent observations, not every recorded delegation. A child with
  a verified local session link opens when tapped. Unavailable, expired,
  or remote links remain informational. Older servers may not support
  [live observations](http-api-routes.md#linked-session-status); their
  unverified workers show **Status unknown**.
- **Share photos:** choose ev in the iOS share sheet. New Session offers
  the saved pictures in an unsent draft the next time ev opens. If a
  share fails or leaves pictures out, the share sheet says why.
- **GitHub:** with [server GitHub access](http-api-routes.md#github)
  configured, browse issues and PRs, write comments or review replies,
  and follow a failed check to its job attempt and log. Logs open near
  the first error, or near the end if no error marker exists. On a PR,
  **Start Session** uses the PR as input, and **Merge** merges the commit
  you read, by the method you choose; a newer push stops it. On an issue,
  **Actions > Plan a fix**, and on a PR **Actions > Plan a review**, open
  an editable draft; a first line of `/plan` starts in Plan mode. A write in flight retains its operation ID across
  relaunch, so recovery observes it rather than posting a second time.

Documents, file browsing, and terminal access are not available in this
app. Cross-machine child-session navigation is not supported. The app
discovers servers with Bonjour, tailnet
announcements, a pairing code, or a manually named host; the server's
`/v1/machines` inventory works only over its Unix socket.

## Verify the app

See [Contributing](../CONTRIBUTING.md) for repo-wide checks and profiling.
Run these from `apps/ios`:

```sh
make test                                     # EvKit wire and fold tests
make test-app SIMULATOR='<installed name>'      # app-model tests; no server
```

The UI gallery does not need a server. The optional visual matrix
captures each selected section in light, dark and large type:

```sh
TEST_RUNNER_EV_GALLERY_VISUAL=1 TEST_RUNNER_EV_GALLERY_ONLY=plan,diff \
xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" \
  -only-testing:EvMobileUITests/GalleryTests
```

Omit `TEST_RUNNER_EV_GALLERY_ONLY` for all sections. The live
`FlowTests` need `TEST_RUNNER_EV_URL`, `TEST_RUNNER_EV_TOKEN` and
`TEST_RUNNER_EV_OPEN`; they approve the waiting call and send a
follow-up. `RealWorkTests` require `TEST_RUNNER_EV_REAL=1` in addition
to the URL and token. They start a new scratch session and let the model
write and run code. Both can spend model tokens.

[DriverTests](../apps/ios/EvMobileUITests/DriverTests.swift) runs
interactive walkthroughs. Set `TEST_RUNNER_EV_DRIVE` to a fresh
directory with an empty `in/`, plus the same server URL and token.
After `out/0.txt` says `ready`, atomically rename each numbered
`in/<n>.cmd` into place and wait for `out/<n>.txt` before sending the
next. Finish with `quit`. Reusing a drive directory replays prior
commands, including any prompts.

### GitHub fixture

For base `GitHubTests` cases, run the
[fixture](../scripts/github-fixture.py) from `apps/ios`:

```sh
python3 ../../scripts/github-fixture.py --port 7470 --slow 4 --lag 8 --drop
```

In a second terminal, start ev on `127.0.0.1:7462` with scratch
`EV_HOME` and `EV_STATE`. Put this in the scratch `$EV_HOME/github.json`
(mode `0600`):

```json
{"token":"fixture","repositories":["fixture/app"],"api_url":"http://127.0.0.1:7470"}
```

Use the scratch **ev** server's bearer token, not the dummy GitHub token,
when running the tests from `apps/ios`:

```sh
fixture_token="$(cat "<scratch EV_STATE>/server-token")"
TEST_RUNNER_EV_GITHUB_FIXTURE="http://127.0.0.1:7462,$fixture_token" \
xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" \
  -only-testing:EvMobileUITests/GitHubTests
```

Optional fixture cases may need extra switches; see
[GitHubTests](../apps/ios/EvMobileUITests/GitHubTests.swift).
