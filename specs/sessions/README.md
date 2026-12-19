# iOS session protocols

A session belongs to its server. The phone owns the current selection,
draft and stream cursor. The server can commit a request after the phone
times out or its view disappears. Each model asks what the phone can still
do safely with the evidence it holds.

| Model | What the guarded configuration checks |
| --- | --- |
| [Start and first input](SessionStart.md) | Keep the machine, session ID and original request across uncertain replies. Admit the first input once within the same journal. |
| [Turn admission](SessionTurn.md) | Keep the displayed turn and input ID. A definitive turn-mismatch refusal lets the person take the input back and send it again. A prior uncertain attempt stays pending. |
| [Stop](SessionStop.md) | A delayed command can cancel only the displayed turn. |
| [Session feed](SessionFeed.md) | A replay is published as live only when the phone can verify that the prefix it shows belongs to the journal that answered. |
| [Questions and approvals](SessionDecision.md) | A refused or stale decision moves no control. Only a fresh, durably recorded decision can take control. |
| [Voice and audio ownership](SessionVoice.md) | Keyed server release, a single phone owner's handoff, and serialized shared audio activation and last-owner deactivation. |
| [Archive](SessionArchive.md) | The phone pins the selected life and confirmed turn. The server checks the incarnation before close, and the list applies the receipt only to that life. |

The [GitHub models](../github) use the same runner for remote writes, draft
acknowledgements, paged lists and log selection. `DraftAck.lateRefusal`
checks that a refused retry cannot forget an earlier POST that may have
succeeded.

## Where each guarantee lives

Paths are relative to the repository root unless shortened in the test
column: `EvKitTests/` is under `apps/ios/EvKit/Tests/`, and
`EvMobileTests/` is under `apps/ios/`. Run EvKit tests with `swift test`
in `apps/ios/EvKit`, app tests with the `EvMobileTests` target, and Rust
tests with `cargo test -p <crate>`.

| Guarantee | Code | Tests |
| --- | --- | --- |
| Start retries keep the attempt key after a gateway error or a refusal that follows an uncertain try; a repository refusal checks the original ID first | `apps/ios/EvMobile/SessionList/Attempt.swift` (`Attempt.settle`), `apps/ios/EvMobile/SessionList/NewSessionView.swift` | `EvMobileTests/SessionStartBoundaryTests.swift`: `aGatewayErrorKeepsTheAdmittedStart`, `aRepositoryRefusalChecksTheOriginalSession`; `EvMobileTests/StartTests.swift`: `aRefusalAfterALostReplyKeepsTheAttempt` |
| A create reply that names another session is not opened | `apps/ios/EvKit/Sources/EvKit/Client.swift` (`createSession`) | `EvKitTests/SessionStartResponseTests.swift`: `aPlainStartOpensOnlyTheRequestedSession`; `crates/ev-session/src/tests/retries.rs`: `a_retried_create_must_ask_for_the_same_session` |
| The first input keeps one ID through a rebuilt destination and a relaunch | `apps/ios/EvMobile/SessionList/FirstInputs.swift`, `apps/ios/EvMobile/SessionDetail/SessionModel+First.swift`, `Started.input` in `apps/ios/EvMobile/SessionList/Board.swift` | `EvMobileTests/SessionStartBoundaryTests.swift`: `rebuildingAStartedDestinationKeepsItsFirstInput`; `EvMobileTests/FirstInputTests.swift`: `anUnsentFirstMessageIsOfferedAfterARelaunch`, `aLostReceiptKeepsItAndARefusalForgetsIt` |
| A steer carries the turn its composer showed; `409 conflict` with `reason: steer_turn_mismatch` queues nothing by itself: a refused steer is handed back by Edit, to be queued by the person under a fresh ID, and one after a lost answer stays unconfirmed | `apps/ios/EvMobile/SessionDetail/SessionState.swift` (`InputTarget`), `apps/ios/EvMobile/SessionDetail/SessionModel.swift` (`send`, `deliver`), `crates/ev-session/src/error.rs` (`steer_turn_mismatch`) | `EvMobileTests/OutgoingTests.swift`: `aRenderedSteerKeepsItsTurn`, `aTurnWithoutAnIDOffersOnlyQueue`, `aGenericSteerConflictDoesNotQueueAnotherInput`, `aMissedSteerIsNotQueuedByItself`, `aMissedSteerAfterALostAnswerStaysUnconfirmed`; `crates/ev-server/src/api/tests.rs`: `turn_bound_input_reports_why_it_missed_the_turn`; `crates/ev-session/src/peers/tests/stops.rs`: `a_request_for_a_turn_that_ended_is_refused_and_starts_no_turn` |
| Only recognized server refusals settle an input, a rename or a write; gateway errors keep the ID | `EvError.isRefusal` and `isCreateRefusal` in `apps/ios/EvKit/Sources/EvKit/Client.swift`, `apps/ios/EvMobile/SessionDetail/Forward.swift` | `EvKitTests/CommandTests.swift` (refusal table), `EvMobileTests/OutgoingTests.swift`: `aGatewayErrorLeavesDeliveryUnknown`; `EvMobileTests/ForwardTests.swift`: `aMissingForwardTargetWasNeverSent` |
| Stop sends the turn on the button that was tapped; control is taken only with that stop | `stopCommand` in `apps/ios/EvMobile/SessionDetail/SessionState.swift`, `Composer.swift`, `SessionMenu.swift`; `commandClaiming` in `apps/ios/EvKit/Sources/EvKit/Client.swift` | `EvMobileTests/StopTargetTests.swift`: `stopKeepsTheTurnOnItsButton`; `EvKitTests/InterruptControlTests.swift`: `aGuardedServerTakesControlOnlyWithTheStop`, `aStaleGuardedStopChangesNoController` |
| A feed resumes only within one journal life | `apps/ios/EvKit/Sources/EvKit/Follow.swift`, `apps/ios/EvKit/Sources/EvKit/EventLog.swift`, `crates/ev-server/src/stream.rs` (`X-Ev-Lineage`) | `EvKitTests/FollowTests.swift`: `aReplacedJournalIsNeverMixedWithTheOldOne`, `aViewThatComesBackOverAnotherLifesLogStartsOver`; `EvKitTests/EventLogTests.swift`: `resumingAheadOfDiskRepairsASameLengthOverwrite`; `crates/ev-server/src/stream/tests.rs`: `journal_lineage_changes_after_a_same_length_offline_restore` |
| A decision refused for control is never followed by a claim; a fresh decision takes control only when recorded | `commandClaiming` in `apps/ios/EvKit/Sources/EvKit/Client.swift`, `apps/ios/EvMobile/SessionDetail/SessionCommands.swift` | `EvKitTests/InterruptControlTests.swift`: `aGatewayErrorIsNotARefusal`, `aDecisionWithoutTheCapabilityIsNotClaimed`, `aStaleGuardedDecisionChangesNoController`; `crates/ev-session/src/tests/retries.rs`: `decision_take_control_only_claims_for_a_fresh_durable_decision` |
| A room whose admission reply was lost is released by its attempt | `apps/ios/EvMobile/Voice/CodexRoom.swift` (`release`, `reconcile`) | `EvMobileTests/VoiceAdmissionLossTests.swift`: `aLostRoomReceiptDoesNotConfirmRelease`; `EvMobileTests/RoomOwnershipTests.swift`: `aRoomWhoseAdmissionAnswerWasLostIsReleasedByItsAttempt` |
| One room's teardown never deactivates its replacement's audio | `apps/ios/EvMobile/Voice/AudioHolds.swift`, `apps/ios/EvMobile/Voice/RoomAudio.swift` | `EvMobileTests/AudioHoldsTests.swift`: `anOldRoomsTeardownLeavesTheReplacementItsSession`, `aFailedAudioActivationLeavesNoOwner` |
| An archive closes only the selected life and the confirmed turn | `apps/ios/EvKit/Sources/EvKit/Archive.swift`, `apps/ios/EvMobile/SessionDetail/SessionMenu.swift` (`archiveLife`), `apps/ios/EvMobile/SessionList/SessionsView.swift`, `crates/ev-session/src/lifecycle.rs` (`check_archive_incarnation`) | `EvKitTests/ArchiveTests.swift`: `aReplacementIsNeverAskedAboutOrArchived`, `aGuardedArchiveNamesTheSelectedLife`, `anIdleParentWithADelegatedApprovalReachesItsChildren`; `EvMobileTests/ArchiveMenuTests.swift`: `archiveFollowsTheFeedShownNotLateMetadata`; `crates/ev-server/src/api/tests.rs`: `a_delayed_ios_archive_leaves_the_replacement_open`; `crates/ev-session/src/peers/tests/subagents.rs`: `stale_archive_refuses_a_replacement_before_child_preflight` |
| A failed archive is read back only as evidence about the selected life; cleanup after close carries `reason: archive_closed` | `apps/ios/EvKit/Sources/EvKit/Archive.swift`, `after_close` in `crates/ev-session/src/lifecycle.rs` | `EvKitTests/ArchiveTests.swift`: `aClosedReplacementIsNotThisArchive`, `aCleanupErrorAfterCloseChecksTheSelectedLife`; `crates/ev-server/src/api/tests.rs`: `confirmed_archive_retries_pending_workspace_cleanup_after_restart` |
| A delayed archive receipt removes only its own life's row | `apps/ios/EvMobile/SessionList/SessionsModel.swift` (`archived`), `apps/ios/EvMobile/SessionList/BulkArchive.swift` | `EvMobileTests/SessionArchiveReceiptTests.swift`: `aDelayedArchiveSuccessPreservesAnAlreadyVisibleReplacement`; `EvMobileTests/ArchiveFenceTests.swift`; `EvMobileTests/BulkArchiveTests.swift`: `eachPickedLifeIsArchivedOnlyWhileIdle` |
| Rename rebases only on `reason: title_revision_mismatch` | `apps/ios/EvKit/Sources/EvKit/Rename.swift`, `apps/ios/EvMobile/SessionDetail/RenameSheet.swift` | `EvKitTests/RenameTests.swift`: `anUnrelatedConflictOnRetryKeepsTheRenameIdentity`; `crates/ev-server/src/api/tests.rs`: `meta_revisions_guard_only_the_fields_a_change_supplies` |
| A refused retry of a GitHub write keeps the pending ID | `apps/ios/EvKit/Sources/EvKit/GitHubFlows.swift` (`Draft.send`, `Draft.failed`), `apps/ios/EvMobile/GitHub/WriteSheet.swift` | `EvKitTests/GitHubFlowTests.swift`: `aRefusedRetryCannotRejectThePreviousPost` |

## Run the checks

From the repository root, set `TLA2TOOLS` to the absolute path of
`tla2tools.jar`. These configurations were checked with TLC 2.19
(TLA+ tools v1.7.4), one worker and no fairness assumptions.

```sh
sh specs/github/check.sh "$PWD"/specs/sessions/*.cfg "$PWD"/specs/github/*.cfg
```

Each plain `.cfg` must exhaust its finite state space. Each named variant
must produce the violation specified in that file. Most variants remove
a guard. The positive witnesses instead use the guarded protocol and ask
TLC to refute an assertion that a useful outcome can never happen.
The per-model notes give the bounds, shortest useful traces, implementation
tests and remaining assumptions. These independent state machines share
protocol boundaries; they do not constitute one composed liveness proof.
