# Archiving from iOS

An archive may close only the session incarnation selected on the phone.
Stopping an active turn requires the person's confirmation of that exact
turn. Once iOS learns that incarnation is closed, a stale list read cannot
restore its row and a delayed receipt cannot hide a visible replacement.

## Boundaries

- `Tap` captures the visible incarnation and turn. An active row offers that turn for confirmation. For an idle row, `Observe` reads the server again and checks the selected incarnation. Finding a turn there offers it to the person. `Confirm` records the life and turn on that prompt. `Dismiss` sends nothing. A turn can change while the prompt is open or the request is in flight. [List](../../apps/ios/EvMobile/SessionList/SessionsView.swift), [detail menu](../../apps/ios/EvMobile/SessionDetail/SessionMenu.swift) and [EvKit archive](../../apps/ios/EvKit/Sources/EvKit/Archive.swift).
- `Send` uses the selected incarnation and either the confirmed turn ID or the idle precondition. `Load` resolves the session on the server. `Admit` checks the journal incarnation and turn and sets the closing fence before cancellation. `FinishClose` records the durable close. A failed append can leave the stop effect visible even when the close fails. [HTTP handler](../../crates/ev-server/src/sessions.rs), [archive request](../../crates/ev-protocol/src/lib.rs) and [session lifecycle](../../crates/ev-session/src/lifecycle.rs).
- `Timeout` starts recovery while the archive PUT can still execute. `Readback` uses a GET of the selected incarnation. An open observation leaves the request uncertain. A closed observation establishes its state even if another client closed it. [Archive recovery](../../apps/ios/EvKit/Sources/EvKit/Archive.swift).
- `StartRead`, `Sample` and `Publish` separate generation allocation, the list snapshot and its publication. On the main actor, `Notice` fences reads already started on that server and removes the row only when its incarnation matches. An already visible replacement survives. [Session list](../../apps/ios/EvMobile/SessionList/SessionsModel.swift).

The model covers one archive attempt against a top-level session on one
machine, with two sequential journal incarnations at the same ID. Each life
can start a turn, return to idle and start another turn. Two list reads can
overlap and publish out of order. Deletion and recreation are one step
following durable close. The missing session between them cannot authorize
an archive. The check covers clients and servers using the incarnation
precondition. Against a server without `archive-incarnation-precondition-v1`
the iOS action still pins the selected life: it reads the session before a
confirmed archive and sends nothing when the read fails or finds another
life, which leaves a window between that read and the server's close. The
detail page archives the life its feed shows and refuses while the replay
has not named one. A journal too old to carry an incarnation archives as
before. An idle parent holding a child's delegated approval reports
`approval` with an empty turn; the person is asked about that empty turn,
and confirming it sends the empty turn precondition. The server can still
require separate confirmation to stop the child. Child-stop confirmation, workspace
cleanup, multiple attempts and restarts are outside the bounds. Controller
and workspace rules are assumed to permit the operation. No fairness or
eventual delivery is assumed.

## Checks and traces

All configurations use the same bounds. The plain configuration checks nine
safety properties. Each mutation below removes or changes one rule and must
violate its named property. The last configuration uses the guarded protocol
to demonstrate that a legitimate active-turn cancellation is reachable.

| Configuration | Observable execution |
| --- | --- |
| `select` | A row for A remains visible after replacement by idle B. Skip the selection check for an idle preflight, send and admit an archive of B. |
| `lateSelect` | Tap idle A, replace it with active B and offer to stop B. Deferring the identity check until dispatch prevents the PUT, but the person has already seen the wrong prompt. |
| `life` | Read idle A, delay the archive, replace A with idle B, deliver the request. Both lives have the same empty turn. |
| `turn` | Observe idle, let a turn start, then admit the archive and cancel the new turn. |
| `retarget` | Offer turn 1, confirm it, and construct the request with a different current turn. |
| `skipConsent` | Tap an idle row. Preflight finds an active turn. Bypass the prompt, send and cancel it. |
| `readback` | An error triggers a GET. Accept a closed replacement B as evidence for A. |
| `remove` | Hold A's success receipt, publish B in the list, then erase B when A's receipt arrives. |
| `fence` | Sample A before its archive, apply the success, then let the old list snapshot restore A. |
| `confirmed` | Tap a row that shows idle, observe an active turn on preflight, confirm it, then admit its cancellation. This violates the deliberate assertion `NeverStopsTurnFoundAtPreflight`. |

## Implementation regressions

The original HTTP reproduction held an idle archive of A, created B under
the same session ID, then delivered the request. The server returned
`200 OK` and closed B. The route regression now sends the incarnation
precondition and requires the replacement to remain open.
[Server tests](../../crates/ev-server/src/api/tests.rs) and [#1564](https://github.com/cirocosta/ev/issues/1564).

[EvKit archive tests](../../apps/ios/EvKit/Tests/EvKitTests/ArchiveTests.swift)
exercise the offer and explicit confirmation, idle and active replacement
preflights in `aReplacementIsNeverAskedAboutOrArchived`, the server's refusal
in `aGuardedArchiveNamesTheSelectedLife` and `anIncarnationRefusalIsNotReadBack`,
and foreign readback in `aClosedReplacementIsNotThisArchive` and
`theChosenLifeJudgesTheReadBackOnAnyServer`. `aCleanupErrorAfterCloseChecksTheSelectedLife`
reads a cleanup error tagged `archive_closed` back against the selected life.
`anIdleParentWithADelegatedApprovalReachesItsChildren` covers the parent
without a turn of its own. [ArchiveMenuTests](../../apps/ios/EvMobileTests/ArchiveMenuTests.swift)
`archiveFollowsTheFeedShownNotLateMetadata` binds the detail page to the
feed's life. [SessionArchiveReceiptTests](../../apps/ios/EvMobileTests/SessionArchiveReceiptTests.swift)
holds A's success until B is visible. [ArchiveFenceTests](../../apps/ios/EvMobileTests/ArchiveFenceTests.swift)
holds pre-archive list reads across success. Together these exercise the
two list races tracked in [#1565](https://github.com/cirocosta/ev/issues/1565)
and [#1497](https://github.com/cirocosta/ev/issues/1497). Bulk archive
([BulkArchiveTests](../../apps/ios/EvMobileTests/BulkArchiveTests.swift))
sends both preconditions for idle rows only and is outside this model's
single attempt.

After `archive_turn_mismatch` the list refreshes and asks again only about
the same life with an active turn. A refresh that fails or answers
unchanged can still offer the refused turn; the server refuses it again.

```sh
cargo test -p ev-server --lib api::tests::a_delayed_ios_archive_leaves_the_replacement_open -- --exact
swift test --package-path apps/ios/EvKit --filter Archive
make -C apps/ios test-app
```
