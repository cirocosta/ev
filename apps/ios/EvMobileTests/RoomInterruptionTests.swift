import AVFoundation
@testable import ev
import EvKit
import Foundation
import os
import Testing

/// The system interrupts the room's audio before the room hears of it, and
/// the server, which has not heard either, keeps saying the room is joined
/// and open, poll after poll: nothing the microphone gives goes out (#1405).
@MainActor @Test func anInterruptionShutsTheMicrophoneWhileTheServerSaysJoined() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    await settle()
    sound.hear()
    await settle()
    #expect(link.socket.sends == 1)

    sound.interrupt(telling: false)
    await settle()
    // a packet forced past the tap is not sent either.
    sound.captured?(0, Data(count: LiveRoom.samples * 2))
    sound.hear()
    await settle()
    #expect(sound.captureEpoch == nil)
    #expect(link.socket.sends == 1)
    room.end()
}

/// An interruption ends the room at once, without waiting for its end,
/// which the system may never say, and the room says it was interrupted.
@MainActor @Test func anInterruptedRoomEndsAndSaysSo() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    var reasons: [String?] = []
    room.ended = { reasons.append($0) }
    await room.start()
    await settle()
    sound.interrupt()
    await settle()
    #expect(room.interrupted)
    #expect(reasons.count == 1 && reasons.first != nil)
    #expect(link.ended == 1)
    // nothing more is sent or played for it.
    link.socket.deliver(sequence: 1, epoch: 1)
    sound.hear()
    await settle()
    #expect(link.socket.sends == 0 && sound.played == 0)
}

@MainActor @Test func aRoomThePersonEndsIsNotInterrupted() async {
    let room = CodexRoom(link: FakeLink(), session: "s", sound: FakeSound(), every: .milliseconds(20)) { true }
    await room.start()
    room.end()
    #expect(!room.interrupted)
}

/// Another room waits for the server to let the old one go: its first
/// answer, or, when that was lost, one more asked of it.
@MainActor @Test func aRejoinWaitsForTheServerToLetTheOldRoomGo() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.holdsEnds = true
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    await settle()
    sound.interrupt()
    await settle()
    let released = OSAllocatedUnfairLock<Bool?>(initialState: nil)
    let waiting = Task { @MainActor in
        let answer = await room.release()
        released.withLock { $0 = answer }
    }
    await settle()
    #expect(released.withLock { $0 } == nil)

    // the first answer is lost; the second says the room is gone.
    link.heldEnd.continuation.yield(false)
    await settle()
    #expect(released.withLock { $0 } == nil && link.ended == 2)
    link.heldEnd.continuation.yield(true)
    await waiting.value
    #expect(released.withLock { $0 } == true)
    #expect(link.opened == 1)
}

@Test func onlyTheStartOfAnInterruptionOrAResetLosesTheSound() {
    func interruption(_ type: AVAudioSession.InterruptionType) -> Notification {
        Notification(
            name: AVAudioSession.interruptionNotification, object: nil,
            userInfo: [AVAudioSessionInterruptionTypeKey: type.rawValue]
        )
    }
    #expect(AudioLoss.loses(interruption(.began)))
    #expect(!AudioLoss.loses(interruption(.ended)))
    #expect(AudioLoss.loses(Notification(name: AVAudioSession.mediaServicesWereResetNotification)))
    #expect(!AudioLoss.loses(Notification(name: AVAudioSession.routeChangeNotification)))
}

@Test func theLossIsToldForTheSessionItWatches() {
    let center = NotificationCenter()
    let session = NSObject()
    let lost = OSAllocatedUnfairLock(initialState: 0)
    let loss = AudioLoss(center: center, session: session) { lost.withLock { $0 += 1 } }
    let began = [AVAudioSessionInterruptionTypeKey: AVAudioSession.InterruptionType.began.rawValue]
    let ended = [AVAudioSessionInterruptionTypeKey: AVAudioSession.InterruptionType.ended.rawValue]
    center.post(name: AVAudioSession.interruptionNotification, object: session, userInfo: began)
    center.post(name: AVAudioSession.interruptionNotification, object: session, userInfo: ended)
    center.post(name: AVAudioSession.mediaServicesWereResetNotification, object: session)
    center.post(name: AVAudioSession.interruptionNotification, object: NSObject(), userInfo: began)
    #expect(lost.withLock { $0 } == 2)
    withExtendedLifetime(loss) {}
}

@Test func anInterruptedRoomSaysSoEvenMuted() {
    #expect(VoiceRoom.status(.interrupted, muted: true, room: true, quiet: true) == "Interrupted")
    #expect(VoiceRoom.status(.listening, muted: true, room: true, quiet: true) == "Muted")
}

/// A packet already waiting its turn to be sent is not handed to the
/// socket once the sound is lost, though the room has not yet heard of
/// it: the loss shuts the last gate on the system's thread, and the
/// packet's place is given back once.
@MainActor @Test func aLossStopsAPacketAlreadyPaced() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let pacing = DispatchQueue(label: "test.pace")
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20), pacing: pacing) { true }
    await room.start()
    await settle()
    #expect(sound.captureEpoch != nil)

    pacing.suspend()
    sound.hear()
    #expect(room.unsent == 1)
    // told, and no hop to the main actor yet: the room's own end waits.
    sound.interrupt()
    pacing.resume()
    pacing.sync {}
    #expect(link.socket.sends == 0)
    #expect(room.unsent == 0)
    await settle()
    #expect(room.interrupted)
}

/// A room muted when the system interrupted it rejoins muted: the server
/// says the new room is joined and open, poll after poll, and nothing is
/// sent, until the person unmutes and the server confirms it.
@MainActor @Test func aMutedRoomRejoinsMuted() async throws {
    let links = [FakeLink(), FakeLink()]
    let sounds = [FakeSound(), FakeSound()]
    var made = 0
    let live = LiveVoice(listener: FakeListener(), speaker: FakeSpeaker()) { _, session, muted in
        defer { made += 1 }
        return CodexRoom(
            link: links[made], session: session, sound: sounds[made], every: .milliseconds(20), muted: muted
        ) { true }
    }
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    live.start(room: client, session: "s", after: { 0 }, journalIdentity: true, hold: { _ in }, report: { _ in })
    await settle()
    links[0].answers(muted: true)
    live.toggleMute()
    await settle()
    #expect(live.muted)

    links[0].holdsEnds = true
    sounds[0].interrupt()
    await settle()
    #expect(live.phase == .interrupted)
    live.rejoin()
    await settle()
    // the old room is not let go yet: no new one is asked for.
    #expect(live.phase == .connecting && links[1].opened == 0)
    links[0].heldEnd.continuation.yield(true)
    await settle(200)
    #expect(links[1].opened == 1 && live.muted)

    // joined and unmuted, says the server, poll after poll: still shut.
    for _ in 0 ..< 5 {
        sounds[1].hear()
        await settle(40)
    }
    #expect(sounds[1].captureEpoch == nil && links[1].socket.sends == 0)

    live.toggleMute()
    await settle()
    #expect(links[1].asked == ["unmute"])
    sounds[1].hear()
    await settle()
    #expect(links[1].socket.sends == 1)
    live.end()
}

/// A poll that read the sound as still there, just before the system took
/// it, writes its epoch back after the loss: the loss holds. A packet that
/// waited its turn across it is not sent, nor is one heard after it.
@MainActor @Test func aPollThatReadTheSoundBeforeTheLossCannotReopenIt() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let pacing = DispatchQueue(label: "test.pace")
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20), pacing: pacing) { true }
    await room.start()
    await settle()
    #expect(sound.captureEpoch != nil)

    pacing.suspend()
    sound.hear()
    #expect(room.unsent == 1)
    var lostMidPoll = false
    var sendsAfterPoll: Int?
    sound.afterAvailabilityRead = {
        sound.interrupt()
        lostMidPoll = true
    }
    // the poll ends here, having written its epoch, before the room's own
    // end runs: the packet waiting its turn goes now, and one more is heard.
    room.changed = { _, _ in
        guard lostMidPoll, sendsAfterPoll == nil else { return }
        pacing.resume()
        pacing.sync {}
        sound.hear()
        pacing.sync {}
        sendsAfterPoll = link.socket.sends
    }
    await settle(80)
    #expect(lostMidPoll)
    #expect(sendsAfterPoll == 0)
    #expect(room.unsent == 0)
    await settle()
    #expect(room.interrupted)
}

/// A room the person ends, then starts again at once: the new room is
/// asked for only once the server let the old one go, not into the
/// one-room-per-session lease it still holds.
@MainActor @Test func aNewRoomWaitsForTheEndedOneToBeLetGo() async throws {
    let links = [FakeLink(), FakeLink()]
    var made = 0
    let live = LiveVoice(listener: FakeListener(), speaker: FakeSpeaker()) { _, session, muted in
        defer { made += 1 }
        return CodexRoom(
            link: links[made], session: session, sound: FakeSound(), every: .milliseconds(20), muted: muted
        ) { true }
    }
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let start = {
        live.start(room: client, session: "s", after: { 0 }, journalIdentity: true, hold: { _ in }, report: { _ in })
    }
    start()
    await settle()
    links[0].holdsEnds = true
    live.end()
    #expect(live.phase == .off)
    start()
    await settle()
    #expect(links[0].ended == 1 && links[1].opened == 0, "asked before the old room was let go")
    links[0].heldEnd.continuation.yield(true)
    await settle()
    #expect(links[1].opened == 1)
    live.end()
}

/// End A with its release held, start B, end B before it was asked for,
/// start C: B is never asked for, and C only once A is let go. B's end
/// keeps the wait it owed A.
@MainActor @Test func aRoomEndedWhileItWaitedKeepsTheWaitItOwed() async throws {
    let links = [FakeLink(), FakeLink(), FakeLink()]
    var made = 0
    let live = LiveVoice(listener: FakeListener(), speaker: FakeSpeaker()) { _, session, muted in
        defer { made += 1 }
        return CodexRoom(
            link: links[made], session: session, sound: FakeSound(), every: .milliseconds(20), muted: muted
        ) { true }
    }
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let start = {
        live.start(room: client, session: "s", after: { 0 }, journalIdentity: true, hold: { _ in }, report: { _ in })
    }
    start()
    await settle()
    links[0].holdsEnds = true
    live.end()
    start()
    await settle()
    live.end()
    start()
    await settle()
    #expect(links[1].opened == 0 && links[2].opened == 0, "asked while A held the room")
    links[0].heldEnd.continuation.yield(true)
    await settle(200)
    #expect(links[1].opened == 0, "B ended before it was asked for")
    #expect(links[2].opened == 1)
    live.end()
}

/// A room ended while its open is on its way: the server takes it late,
/// and the room lets it go. The next room is asked for only after that.
@MainActor @Test func aRoomOpenedAfterItEndedIsLetGoBeforeTheNext() async throws {
    let links = [FakeLink(), FakeLink()]
    var made = 0
    let live = LiveVoice(listener: FakeListener(), speaker: FakeSpeaker()) { _, session, muted in
        defer { made += 1 }
        return CodexRoom(
            link: links[made], session: session, sound: FakeSound(), every: .milliseconds(20), muted: muted
        ) { true }
    }
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let start = {
        live.start(room: client, session: "s", after: { 0 }, journalIdentity: true, hold: { _ in }, report: { _ in })
    }
    links[0].holdsOpens = true
    start()
    await settle()
    #expect(links[0].opened == 1)
    live.end()
    start()
    await settle()
    #expect(links[1].opened == 0, "asked while A's open was on its way")
    links[0].heldOpen.continuation.yield()
    await settle(200)
    #expect(links[0].ended == 1, "A, opened late, let go")
    #expect(links[1].opened == 1)
    live.end()
}

/// The network goes: the sound socket closes and the server cannot be
/// asked. The room is interrupted, and can be joined again, as after a
/// call (#1405).
@MainActor @Test func aLostNetworkInterruptsTheRoom() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    var reasons: [String?] = []
    room.ended = { reasons.append($0) }
    await room.start()
    await settle()
    link.failsStatus = true
    link.socket.close()
    await settle()
    #expect(room.interrupted && reasons.count == 1)
}

/// The server ends the room and closes its socket: the room's end, not
/// an interruption to rejoin.
@MainActor @Test func aRoomTheServerEndedIsNotInterrupted() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(200)) { true }
    var ends = 0
    room.ended = { _ in ends += 1 }
    await room.start()
    await settle(40)
    link.endsRoom()
    link.socket.close()
    await settle()
    #expect(!room.interrupted && ends == 1)
}

/// The server stops answering while the socket stays: after ten polls in
/// a row the room is interrupted, with the way back in.
@MainActor @Test func aServerThatStopsAnsweringInterruptsTheRoom() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(10)) { true }
    await room.start()
    await settle(40)
    link.failsStatus = true
    await settle(400)
    #expect(room.interrupted)
}

/// A handoff breaks the media socket while the new network already
/// answers: the server reports the room over because its media dropped.
/// That is an interruption to rejoin, whichever notices first, the poll
/// or the socket (#1405).
@MainActor @Test(arguments: [true, false])
func aReachableMediaLossInterruptsTheRoom(pollFirst: Bool) async {
    let (link, sound) = (FakeLink(), FakeSound())
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(pollFirst ? 10 : 400)) { true }
    await room.start()
    await settle(40)
    link.dropsMedia()
    if pollFirst {
        await settle(80)
    } else {
        link.socket.close()
        await settle()
    }
    #expect(room.interrupted, pollFirst ? "poll first" : "socket first")
}

/// The socket drops while the server's answer is still on its way: the
/// microphone and queued sends stop at once, and a status that still
/// says joined does not open them again.
@MainActor @Test func aLostSocketStopsCaptureBeforeTheServerAnswers() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(400)) { true }
    await room.start()
    await settle(40)
    let epoch = sound.captureEpoch
    #expect(epoch != nil)
    link.holdsStatus = true
    link.socket.close()
    await settle(40)
    // a capture from the old epoch arrives while the probe waits.
    if let epoch {
        sound.captured?(epoch, Data(count: LiveRoom.samples * 2))
    }
    await settle(40)
    #expect(link.socket.sends == 0 && sound.captureEpoch == nil)
    link.heldStatus.continuation.yield()
    await settle()
    #expect(room.interrupted)
}

/// An Unmute reply already on its way when the socket drops: it would
/// open the microphone again, on the sound as well as for sends. The loss
/// latch holds for both: the sound's epoch stays empty, and nothing is
/// queued (#1405).
@MainActor @Test func aLateUnmuteDoesNotReopenCaptureAfterTheSocketDrops() async {
    let (link, sound) = (FakeLink(), FakeSound())
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(400)) { true }
    await room.start()
    await settle(40)
    link.answers(muted: true)
    room.mute(true)
    await settle(40)
    #expect(sound.captureEpoch == nil)
    link.heldAction = "unmute"
    link.answers(muted: false, capture: 3)
    room.mute(false)
    await settle(40)
    link.holdsStatus = true
    link.socket.close()
    await settle(40)
    link.reply.continuation.yield(true)
    await settle(40)
    #expect(sound.captureEpoch == nil, "the late Unmute opened the sound again")
    sound.hear()
    sound.captured?(3, Data(count: LiveRoom.samples * 2))
    await settle(40)
    #expect(link.socket.sends == 0)
}

/// A's admission answer was lost and its release is not confirmed: the
/// next Start opens no room, says why, and holds A's debt; a later Start
/// asks again and opens once the server confirms A is gone (#1495).
@MainActor @Test func aLostAdmissionHoldsTheNextRoomUntilReleased() async throws {
    let links = [FakeLink(), FakeLink(), FakeLink()]
    links[0].openFailure.withLock { $0 = URLError(.networkConnectionLost) }
    links[0].releaseAnswer.withLock { $0 = false }
    var made = 0
    var reports: [String] = []
    let live = LiveVoice(listener: FakeListener(), speaker: FakeSpeaker()) { _, session, muted in
        defer { made += 1 }
        return CodexRoom(
            link: links[made], session: session, sound: FakeSound(), every: .milliseconds(20), muted: muted
        ) { true }
    }
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let start = {
        live.start(
            room: client, session: "s", after: { 0 }, journalIdentity: true, hold: { _ in },
            report: { reports.append($0) }
        )
    }
    start()
    await settle()
    #expect(live.phase == .off, "A's start failed")
    start()
    await settle()
    #expect(links[1].opened == 0, "B is not asked for while A may hold the room")
    #expect(reports.contains { $0.contains("may still be open") })
    links[0].releaseAnswer.withLock { $0 = true }
    start()
    await settle()
    #expect(links[2].opened == 1, "C opens once A is let go")
    #expect(links[0].releasedAttempts.count >= 2)
    live.end()
}

/// A's admission answer was lost and its release is held. B is started,
/// then stopped while it still waits, before it ever asked: B holds
/// nothing, so A stays owed. A's release comes back unconfirmed, and C
/// sends no admission until A's own release is confirmed (#1495).
@MainActor @Test func aRoomStoppedBeforeItAskedLeavesTheDebtWithTheRoomBefore() async throws {
    let links = [FakeLink(), FakeLink(), FakeLink()]
    links[0].openFailure.withLock { $0 = URLError(.networkConnectionLost) }
    links[0].holdsReleases = true
    var made = 0
    let live = LiveVoice(listener: FakeListener(), speaker: FakeSpeaker()) { _, session, muted in
        defer { made += 1 }
        return CodexRoom(
            link: links[made], session: session, sound: FakeSound(), every: .milliseconds(20), muted: muted
        ) { true }
    }
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let start = {
        live.start(room: client, session: "s", after: { 0 }, journalIdentity: true, hold: { _ in }, report: { _ in })
    }
    start() // A: its admission answer is lost; its release is held.
    await settle()
    start() // B waits for A.
    await settle()
    live.end() // B is stopped before it asked.
    await settle()
    links[0].heldRelease.continuation.yield(false) // A's release: not confirmed.
    await settle()
    links[0].heldRelease.continuation.yield(false) // B's retry for A: not confirmed either.
    await settle()
    #expect(links[1].opened == 0, "B never asked")
    start() // C asks for A's release again first.
    await settle()
    #expect(links[2].opened == 0, "no admission for C while A is unconfirmed")
    links[0].heldRelease.continuation.yield(true) // A's own release, confirmed.
    await settle()
    #expect(links[2].opened == 1, "C asks once A is let go")
    #expect(links[0].releasedAttempts.count == 3)
    live.end()
}

/// A's admission answer was lost. B's retry of A's release is out when B
/// is stopped, and a new Start C joins that retry instead of sending its
/// own: one request, and C opens on its yes (#1612).
@MainActor @Test func aStartAfterAStoppedRetryJoinsIt() async throws {
    let links = [FakeLink(), FakeLink(), FakeLink()]
    links[0].openFailure.withLock { $0 = URLError(.networkConnectionLost) }
    links[0].holdsReleases = true
    var made = 0
    let live = LiveVoice(listener: FakeListener(), speaker: FakeSpeaker()) { _, session, muted in
        defer { made += 1 }
        return CodexRoom(
            link: links[made], session: session, sound: FakeSound(), every: .milliseconds(20), muted: muted
        ) { true }
    }
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let start = {
        live.start(room: client, session: "s", after: { 0 }, journalIdentity: true, hold: { _ in }, report: { _ in })
    }
    start() // A: its admission answer is lost; its release is held.
    await settle()
    start() // B waits for A.
    await settle()
    links[0].heldRelease.continuation.yield(false) // A's release: not confirmed.
    await settle()
    #expect(links[0].releasedAttempts.count == 2, "B retries A's release")
    live.end() // B is stopped while its retry is out.
    await settle()
    start() // C finds A still owed.
    await settle()
    #expect(links[0].releasedAttempts.count == 2, "C joins B's retry")
    // two answers, so a second request, if one was sent, cannot hang.
    links[0].heldRelease.continuation.yield(true)
    links[0].heldRelease.continuation.yield(true)
    await settle()
    #expect(links[2].opened == 1, "C opens once A is let go")
    #expect(links[0].releasedAttempts.count == 2)
    live.end()
}
