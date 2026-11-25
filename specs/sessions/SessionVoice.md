# Leaving and replacing a voice room

When I end a voice room on a session and start another, the phone must ignore a
late admission for the room I left. The server must keep its lease until teardown
finishes. Whether the replacement gets in immediately is a separate question.

## Room ownership

[SessionVoice](SessionVoice.tla) models three explicit starts from one
`LiveVoice` on one server and session. The selected room belongs to the page.
The server owns admission and release. The phone cannot infer either from a
timeout. Three visits allow B to be started and ended while A's release is
pending, before C asks for the room.

| Transition | Implementation boundary |
| --- | --- |
| Start, End, Skip | [LiveVoice](../../apps/ios/EvMobile/Voice/LiveVoice.swift) starts a task that waits for the preceding release. Ending a waiting room carries that dependency to its successor. Recreating the session view creates a new owner and release chain. |
| Ask, Received, OpenFailed | [CodexRoom](../../apps/ios/EvMobile/Voice/CodexRoom.swift) checks `over` before opening and on receipt. A late admission with a key goes to cleanup. An uncertain open without its key can leave a live lease. |
| Admit, Stop, Release | [Server room](../../crates/ev-server/src/voice/room.rs) checks and inserts under the admissions lock. The stop request and completion of `owner.close()` are separate actions. Successful DELETE waits for release. |
| EndReply | Ordinary End lets the local chain continue after two failed DELETEs. A fresh Start can still receive a conflict. Interrupted-room Rejoin separately requires a successful release. |

`ReleaseOrder` observes a new POST crossing an earlier unfinished open or
release on that page. `OnlySelectedAudio` checks authorization to attach the
phone's sound when the POST replies. `OneRoom` counts actual server leases.
The model treats each distinct visit as a fresh attempt and collapses the
session, attempt, room and generation into its key. It assumes exact-key End
routing and a genuine server response for an absent room. Media packet epochs,
two pages sharing the same session, and process restart are outside this model.
There are no fairness or time bounds and no claim that a replacement succeeds.

| Configuration | Short counterexample or check |
| --- | --- |
| Guarded | All three safety properties hold for the bounded graph. |
| `forgetPrior` | End A while its open is pending. Start and end B before it asks. C overtakes A when B forgets its wait. |
| `lateAttach` | End A after sending its open. Its accepted reply starts A's local audio. |
| `stopIsRelease` | A's admitted reply is lost. Start B and request A's stop. B gets a lease while A is still cleaning up. |
| `unknownOpen` | With all guards intact, A's admission reply is lost. B's fresh POST receives busy from A. The extra desired property fails. The model has no release by attempt; the app closes this gap outside it ([#1495](https://github.com/cirocosta/ev/issues/1495)). |

The [iOS room tests](../../apps/ios/EvMobileTests/RoomInterruptionTests.swift)
hold a late open, hold an End, and end B before A settles. The
[ambiguous-admission test](../../apps/ios/EvMobileTests/VoiceAdmissionLossTests.swift)
`aLostRoomReceiptDoesNotConfirmRelease` drops an accepted open reply after
End: the room has no key, so it is released by its attempt and counts as let
go only once the server confirms. [RoomOwnershipTests](../../apps/ios/EvMobileTests/RoomOwnershipTests.swift)
`aRoomWhoseAdmissionAnswerWasLostIsReleasedByItsAttempt` covers the same
release without the End race.
The server test `delete_acknowledges_only_after_the_session_lease_is_free`
starts a new room after a successful DELETE and checks its generation and
journal. [Server tests](../../crates/ev-server/src/voice/room/tests.rs)

## Device audio ownership

[SessionVoiceAudio](SessionVoiceAudio.tla) asks whether A's local teardown can
deactivate B's audio session after the server handoff. It starts with room A up,
allows room B to start after End, and checks that the OS session remains active
once B has registered its activation. Calls succeed and only these two room
instances change the audio session. System interruptions, dictation
([Microphone](../../apps/ios/EvMobile/Voice/Microphone.swift)), and fallback
speech ([LiveVoice](../../apps/ios/EvMobile/Voice/LiveVoice.swift)) can also
affect the process-wide session. A guarantee across those owners requires
coordinating their calls too.

[RoomAudio](../../apps/ios/EvMobile/Voice/RoomAudio.swift) enqueues teardown on
each room's own setup queue. The `split` variant records the former race:
A decides it is the last owner, B activates and registers, then A deactivates B.

[AudioHolds](../../apps/ios/EvMobile/Voice/AudioHolds.swift)
serializes each room's `setActive` call with its ownership-count change. Only
the last release deactivates the session. A failed activation acquires no
ownership. Engine setup, capture and playback stay on their per-room paths.

The [two-room regression](../../apps/ios/EvMobileTests/AudioHoldsTests.swift)
holds an activation or deactivation while the other room acts. It checks the
resulting state using an injected audio effect. The OS and hardware are outside
that test. [Issue #1563](https://github.com/cirocosta/ev/issues/1563)
