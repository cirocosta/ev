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
