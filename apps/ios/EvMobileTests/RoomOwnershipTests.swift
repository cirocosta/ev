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
    await until("the microphone opens") { sound.captureEpoch != nil }
    // joined and open: what the microphone hears goes out.
    sound.hear()
    await until("the first packet is sent") { link.socket.sends == 1 }

    // the person mutes. the server, which has not heard yet, keeps
    // answering that the room is open, poll after poll.
    room.mute(true)
    link.answers(muted: false)
    var polled = link.polled
    await until("a poll after the mute has been adopted") { link.polled >= polled + 2 }
    // nothing is captured at the tap, and nothing forced past it is sent:
    // both are refused at once, at the shut gate.
    sound.hear()
    sound.captured?(0, Data(count: 960))
    #expect(link.socket.sends == 1)
    #expect(sound.captureEpoch == nil)
    #expect(link.asked == ["mute"])

    // only the person's own unmute opens it again, once it is answered.
    room.mute(false)
    link.answers(muted: false, capture: 2)
    polled = link.polled
    await until("a poll after the unmute has been adopted") { link.polled >= polled + 2 }
    sound.hear()
    #expect(sound.captureEpoch == nil, "held until the unmute is answered")
    link.reply.continuation.yield(true)
    await until("the unmute's answer opens capture") { sound.captureEpoch == 2 }
    sound.captured?(0, Data(count: 960))
    sound.hear()
    await until("the next packet is sent") { link.socket.sends == 2 }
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
    await until("the socket is read") { link.socket.entered == 1 }
    link.socket.deliver(sequence: 1, epoch: 1)
    await until("the first packet is played") { sound.played == 1 }

    // the person cuts in; the server still sends what it had of the old
    // stretch, and still reports the old epoch.
    room.interrupt()
    link.socket.deliver(sequence: 2, epoch: 1)
    link.socket.deliver(sequence: 3, epoch: 1)
    // the room asked for a fourth packet: the second and third were handled.
    await until("the old stretch is handled") { link.socket.entered == 4 }
    #expect(sound.played == 1)
    #expect(link.asked == ["interrupt"])

    // what it says next, under a newer epoch, is played only once the cut
    // is answered.
    link.answers(muted: false, epoch: 2)
    link.socket.deliver(sequence: 4, epoch: 2)
    await until("the packet during the cut is handled") { link.socket.entered == 5 }
    #expect(sound.played == 1)
    link.answers(muted: false, epoch: 3)
    link.reply.continuation.yield(true)
    // the cut's own answer, adopted: the speaker plays newer sound again.
    await until("the cut is answered") { !room.cutting }
    // each at its own boundary: the old epoch stays out after the answer,
    // and the newest plays.
    link.socket.deliver(sequence: 5, epoch: 2)
    await until("the old-epoch packet is handled") { link.socket.entered == 6 }
    #expect(sound.played == 1, "the old epoch stays out after the answer")
    link.socket.deliver(sequence: 6, epoch: 3)
    await until("the newest packet is handled") { link.socket.entered == 7 }
    #expect(sound.played == 2, "the newest epoch plays")
    room.end()
}

@MainActor @Test func aLostInterruptReplyNeverReopensTheSpeaker() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.heldAction = "interrupt"
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    var reason: String?
    room.ended = { reason = $0 }
    await room.start()
    await until("the socket is read") { link.socket.entered == 1 }
    room.interrupt()
    link.answers(muted: false, epoch: 2)
    link.socket.deliver(sequence: 1, epoch: 2)
    await until("the packet during the cut is handled") { link.socket.entered == 2 }
    link.reply.continuation.yield(false)
    await until("the lost reply ends the room") { reason != nil }
    #expect(sound.played == 0)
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
/// by its attempt, which the server never admits after, and only once the
/// server confirms none is held; the creating request is never sent again,
/// and A gets no socket and no microphone.
@MainActor @Test func aRoomWhoseAdmissionAnswerWasLostIsReleasedByItsAttempt() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.openFailure.withLock { $0 = URLError(.networkConnectionLost) }
    link.releaseAnswer.withLock { $0 = false }
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    #expect(await !room.release(), "not confirmed: not let go")
    link.releaseAnswer.withLock { $0 = true }
    #expect(await room.release())
    #expect(link.opened == 1, "no second creating request")
    #expect(link.releasedAttempts.count == 2 && Set(link.releasedAttempts) == Set(link.openedAttempts))
    sound.hear()
    #expect(link.socket.sends == 0 && sound.captureEpoch == nil, "no socket or capture for A")
}

/// Two starts that find the same room owed while its release is out ask
/// the server once and share its answer: a second request could time out
/// after the first was confirmed, and refuse a start for nothing (#1612).
@MainActor @Test func overlappingReleasesOfOneRoomShareOneRequest() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.openFailure.withLock { $0 = URLError(.networkConnectionLost) }
    link.holdsReleases = true
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    let first = Task { await room.release() }
    await until("the first release is out") { link.releasedAttempts.count == 1 }
    let second = Task { await room.release() }
    await settle()
    #expect(link.releasedAttempts.count == 1, "the second joins the first")
    // two answers, so a second request, if one was sent, cannot hang.
    link.heldRelease.continuation.yield(true)
    link.heldRelease.continuation.yield(true)
    let (a, b) = await (first.value, second.value)
    #expect(a && b)
    #expect(await room.release(), "confirmed: not asked again")
    #expect(link.releasedAttempts.count == 1)
}

/// A refused admission held nothing, and a server that cannot release by
/// attempt lets an unattached room go by itself: neither is asked.
@MainActor @Test func aRefusedOrLegacyAdmissionIsNotReleasedByAttempt() async {
    let refused = FakeLink()
    // the server's own refusal: a code a gateway could also send is not one.
    refused.openFailure.withLock { $0 = EvError(status: 409, code: "conflict", message: "already on") }
    refused.releaseAnswer.withLock { $0 = false }
    let first = CodexRoom(link: refused, session: "s", sound: FakeSound(), every: .milliseconds(20)) { true }
    await first.start()
    #expect(await first.release())
    #expect(refused.releasedAttempts.isEmpty)

    let legacy = FakeLink()
    legacy.openFailure.withLock { $0 = URLError(.timedOut) }
    let old = CodexRoom(link: legacy, session: "s", sound: FakeSound(), every: .milliseconds(20)) { true }
    await old.start()
    #expect(await old.release())
    #expect(legacy.opened == 1)
}

@MainActor
private final class LastState {
    var state: LiveRoom.State?
    var speaking = false
    /// The revision and mute of each snapshot shown, in order.
    var shown: [(revision: UInt64?, muted: Bool)] = []
}

/// A server that names its snapshot's revision is asked with the one last
/// read, answers a quiet room briefly, and the room stays as it was; a
/// change, such as its end, is still read in full. A server that does not
/// is asked as before (#1417).
@MainActor @Test(arguments: [false, true]) func aQuietRoomIsAskedWithItsRevision(revises: Bool) async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.revises = revises
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    let seen = LastState()
    room.changed = { snapshot, _ in seen.state = snapshot.state }
    await room.start()
    await until("the microphone opens") { sound.captureEpoch != nil }
    let polled = link.polled
    await until("a few quiet polls") { link.polled >= polled + 3 }
    #expect(link.askedSince.first == .some(nil), "the first status is read in full")
    #expect(link.askedSince.dropFirst().allSatisfy { $0 == (revises ? 1 : nil) })
    #expect(revises ? link.briefs >= 3 : link.briefs == 0)
    #expect(sound.captureEpoch != nil && seen.state == .ready, "a brief answer keeps the room as it was")
    link.endsRoom()
    await until("the end is read") { seen.state == .ended }
    room.end()
}

/// A poll answered briefly for revision 1 is held while a control's
/// answer for revision 2 is adopted: when the poll's answer arrives, the
/// older snapshot is not shown again, and the poll is no miss (#1417).
@MainActor @Test func aLateBriefAnswerDoesNotShowAnOlderRoom() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.revises = true
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    let seen = LastState()
    room.changed = { snapshot, _ in seen.shown.append((snapshot.revision, snapshot.muted)) }
    await room.start()
    await until("quiet polls are answered briefly") { link.briefs >= 2 }
    link.holdsStatus = true
    let polled = link.polled
    await until("a brief poll is held") { link.polled == polled + 1 }
    link.answers(muted: true) // revision 2, which the mute's answer says.
    room.mute(true)
    await until("the mute's answer is shown") { seen.shown.last?.revision == 2 }
    let before = seen.shown.count
    link.holdsStatus = false
    link.heldStatus.continuation.yield()
    await until("the held poll is answered, and the next") { link.polled >= polled + 2 }
    #expect(seen.shown.dropFirst(before).allSatisfy { $0.revision == 2 && $0.muted }, "no older room shown")
    #expect(!room.interrupted)
    room.end()
}

/// Brief answers still carry what only the phone knows: playout that ends
/// shows at once, and a brief answer ends a streak of misses (#1417).
@MainActor @Test func aBriefAnswerKeepsLocalPlayoutAndEndsMisses() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.revises = true
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(10)) { true }
    let seen = LastState()
    room.changed = { _, speaking in seen.speaking = speaking }
    await room.start()
    await until("quiet polls are answered briefly") { link.briefs >= 2 }
    sound.speaking = true
    await until("playout shows") { seen.speaking }
    let briefs = link.briefs
    sound.speaking = false
    await until("playout's end shows") { !seen.speaking }
    #expect(link.briefs > briefs, "on brief answers")
    // six misses, a brief answer, six more: never ten in a row.
    link.failsStatus = true
    var polled = link.polled
    await until("six misses") { link.polled >= polled + 6 }
    let answered = link.briefs
    link.failsStatus = false
    await until("a brief answer") { link.briefs > answered }
    link.failsStatus = true
    polled = link.polled
    await until("six more misses") { link.polled >= polled + 6 }
    #expect(!room.interrupted, "a brief answer ended the streak")
    room.end()
}
