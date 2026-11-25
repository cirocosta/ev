@testable import ev
import EvKit
import Foundation
import os
import Testing

@MainActor @Test func anOldStatusDoesNotOpenAMicrophoneThePersonShut() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.heldAction = "unmute"
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    await settle()
    // joined and open: what the microphone hears goes out.
    sound.hear()
    await settle()
    #expect(link.socket.sends == 1)

    // the person mutes. the server, which has not heard yet, keeps
    // answering that the room is open, poll after poll.
    room.mute(true)
    link.answers(muted: false)
    await settle()
    // nothing is captured at the tap, and nothing forced past it is sent.
    sound.hear()
    sound.captured?(0, Data(count: 960))
    await settle()
    #expect(link.socket.sends == 1)
    #expect(sound.captureEpoch == nil)
    #expect(link.asked == ["mute"])

    // only the person's own unmute opens it again.
    room.mute(false)
    link.answers(muted: false, capture: 2)
    await settle()
    sound.hear()
    #expect(sound.captureEpoch == nil)
    link.reply.continuation.yield(true)
    await settle()
    sound.captured?(0, Data(count: 960))
    sound.hear()
    await settle()
    #expect(link.socket.epochs == [0, 2])
    room.end()
}

/// A quiet room polls on the main actor a few times a second: with the
/// diagnostics off, no answer is kept or compared for their notes.
@MainActor @Test(arguments: [false, true]) func pollsAreCountedOnlyForTheNotes(diagnosing: Bool) async {
    let link = FakeLink()
    let room = CodexRoom(
        link: link, session: "s", sound: FakeSound(), every: .milliseconds(20), diagnosing: diagnosing
    ) { true }
    await room.start()
    await settle()
    if diagnosing {
        #expect((room.traffic?.polls ?? 0) > 1)
    } else {
        #expect(room.traffic == nil)
    }
    room.end()
}

@MainActor @Test func afterACutInOldSoundIsNotPlayed() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.heldAction = "interrupt"
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    await settle()
    link.socket.deliver(sequence: 1, epoch: 1)
    await settle()
    #expect(sound.played == 1)

    // the person cuts in; the server still sends what it had of the old
    // stretch, and still reports the old epoch.
    room.interrupt()
    link.socket.deliver(sequence: 2, epoch: 1)
    link.socket.deliver(sequence: 3, epoch: 1)
    await settle()
    #expect(sound.played == 1)
    #expect(link.asked == ["interrupt"])

    // what it says next, under a newer epoch, is played.
    link.answers(muted: false, epoch: 2)
    link.socket.deliver(sequence: 4, epoch: 2)
    await settle()
    #expect(sound.played == 1)
    link.answers(muted: false, epoch: 3)
    link.reply.continuation.yield(true)
    await settle()
    link.socket.deliver(sequence: 5, epoch: 2)
    link.socket.deliver(sequence: 6, epoch: 3)
    await settle()
    #expect(sound.played == 2)
    room.end()
}

@MainActor @Test func aLostInterruptReplyNeverReopensTheSpeaker() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.heldAction = "interrupt"
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    var reason: String?
    room.ended = { reason = $0 }
    await room.start()
    await settle()
    room.interrupt()
    link.answers(muted: false, epoch: 2)
    link.socket.deliver(sequence: 1, epoch: 2)
    await settle()
    link.reply.continuation.yield(false)
    await settle()
    #expect(sound.played == 0)
    #expect(reason != nil)
}

@MainActor @Test func aRoomThatWasLeftBeforeItWasAdmittedNeverStartsItsSound() async {
    let (link, sound) = (FakeLink(), FakeSound())
    var reasons: [String?] = []
    // the question for the microphone is still open when the person leaves.
    let gate = AsyncStream<Bool>.makeStream()
    let room = CodexRoom(link: link, session: "s", sound: sound) {
        for await answer in gate.stream {
            return answer
        }
        return false
    }
    room.ended = { reasons.append($0) }
    // the server is never asked: no start of it can be in the journal,
    // and the next room's place there is not in doubt (#1422).
    var asked = 0
    room.asking = { asked += 1 }
    let starting = Task { await room.start() }
    await settle(30)
    room.end()
    gate.continuation.yield(true)
    await starting.value
    await settle()
    sound.hear()
    await settle()
    #expect(link.socket.sends == 0 && sound.played == 0)
    #expect(reasons == [nil] && asked == 0)
}

/// A room says it asks the server before it does: the phone counts it as
/// a room that may start, whatever it hears of it after (#1422).
@MainActor @Test func aRoomSaysItAsksTheServerFirst() async {
    let room = CodexRoom(link: FakeLink(), session: "s", sound: FakeSound(), every: .milliseconds(20)) { true }
    var told: [String] = []
    room.asking = { told.append("asking") }
    room.changed = { _, _ in
        if told.last != "admitted" {
            told.append("admitted")
        }
    }
    await room.start()
    room.end()
    await settle()
    #expect(told == ["asking", "admitted"])
}

/// Runs a room whose `ended` names the room itself, as a page's identity
/// check may, and ends it; gives what is left of it once all has settled.
@MainActor private func roomLeftBehind(allowed: Bool) async -> (room: CodexRoom?, ends: Int) {
    weak var left: CodexRoom?
    var ends = 0
    do {
        let room = CodexRoom(link: FakeLink(), session: "s", sound: FakeSound(), every: .milliseconds(20)) { allowed }
        left = room
        room.ended = { _ in
            ends += room.muted ? 0 : 1
        }
        await room.start()
        await settle()
        // a second end says nothing more.
        room.end()
        room.end()
    }
    // what was pending settles: the poll, the socket's reader, the end.
    await settle()
    return (left, ends)
}

/// Ended by the person, or ending itself when the microphone is refused:
/// either way the room is let go, and says it ended once.
@MainActor @Test(arguments: [true, false]) func aRoomIsLetGo(allowed: Bool) async {
    let after = await roomLeftBehind(allowed: allowed)
    #expect(after.room == nil)
    #expect(after.ends == 1)
}

/// The server admitted room A and its answer was lost (#1495): A is let go
/// before the next room, by asking again under A's own attempt and ending
/// what that finds, with no socket and no microphone for A.
@MainActor @Test func aRoomWhoseAdmissionAnswerWasLostIsLetGo() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.openFailure.withLock { $0 = URLError(.networkConnectionLost) }
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    #expect(link.opened == 1 && link.ended == 0)
    #expect(await room.release(), "let go once its admission is found and ended")
    #expect(link.opened == 2 && link.ended == 1)
    #expect(Set(link.openedAttempts).count == 1, "asked again as itself, not as a new room")
    sound.hear()
    #expect(link.socket.sends == 0 && sound.captureEpoch == nil, "no socket or capture for A")
}

/// A refused admission held nothing; one whose window has passed holds
/// nothing any more; one near the end of its window is waited for.
@MainActor @Test func aRefusedOrExpiredAdmissionIsNotAskedAgain() async {
    let refused = FakeLink()
    refused.openFailure.withLock { $0 = EvError(status: 409, code: "busy", message: "already on") }
    let first = CodexRoom(link: refused, session: "s", sound: FakeSound(), every: .milliseconds(20)) { true }
    await first.start()
    #expect(await first.release())
    #expect(refused.opened == 1)

    let expired = FakeLink()
    expired.openFailure.withLock { $0 = URLError(.timedOut) }
    let late = CodexRoom(
        link: expired, session: "s", sound: FakeSound(), every: .milliseconds(20), admission: .seconds(-3)
    ) { true }
    await late.start()
    #expect(await late.release())
    #expect(expired.opened == 1, "past its window: nothing to find")

    let nearly = FakeLink()
    nearly.openFailure.withLock { $0 = URLError(.timedOut) }
    let edge = CodexRoom(
        link: nearly, session: "s", sound: FakeSound(), every: .milliseconds(20), admission: .seconds(1)
    ) { true }
    await edge.start()
    #expect(await !edge.release(), "near the window's end: held, not asked again")
    #expect(nearly.opened == 1)
}
