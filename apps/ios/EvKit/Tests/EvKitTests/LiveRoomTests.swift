@testable import EvKit
import Foundation
import Testing

// MARK: the way in from the new session page

private let nativeRoomCapabilities = [LiveRoom.capability, LiveRoom.journalIdentityCapability]

/// The page offers a room only on a machine that holds rooms, only from
/// an empty field, and not to a tap while something else is under way.
@Test func aRoomIsOfferedWhereOneCanStart() {
    let rooms = ["other"] + nativeRoomCapabilities
    #expect(LiveRoom.offer(capabilities: rooms, draft: "", busy: false) == .ready)
    // dictation listens, or a session is being made: shown, not tappable.
    #expect(LiveRoom.offer(capabilities: rooms, draft: "", busy: true) == .held)
    // words are typed: the card is about them, whatever else goes on.
    #expect(LiveRoom.offer(capabilities: rooms, draft: "fix it", busy: false) == .absent)
    #expect(LiveRoom.offer(capabilities: rooms, draft: " ", busy: true) == .absent)
    // an older server, and one that has not answered yet.
    #expect(LiveRoom.offer(capabilities: [LiveRoom.capability], draft: "", busy: false) == .absent)
    #expect(LiveRoom.offer(capabilities: ["other"], draft: "", busy: false) == .absent)
    #expect(LiveRoom.offer(capabilities: [], draft: "", busy: false) == .absent)
    #expect(LiveRoom.offer(capabilities: nil, draft: "", busy: false) == .absent)
}

/// A link's request waits for the machine's first answer and for nothing
/// else: it starts on a server with rooms, and is over where there is
/// none or where nobody answers.
@Test func aRequestForARoomWaitsOnlyForTheMachinesAnswer() {
    #expect(LiveRoom.request(capabilities: nil, unreachable: false) == .waits)
    #expect(LiveRoom.request(capabilities: nil, unreachable: true) == .refused)
    #expect(LiveRoom.request(capabilities: nativeRoomCapabilities, unreachable: false) == .starts)
    #expect(LiveRoom.request(capabilities: [LiveRoom.capability], unreachable: false) == .refused)
    #expect(LiveRoom.request(capabilities: ["other"], unreachable: false) == .refused)
    #expect(LiveRoom.request(capabilities: [], unreachable: true) == .refused)
}

/// A machine that held rooms when it last answered, and does not answer
/// now, is not tried: a start against it could open a microphone long
/// after the tap, when it comes back.
@Test func aRememberedRoomDoesNotOutweighAMachineThatIsAway() {
    #expect(LiveRoom.request(capabilities: nativeRoomCapabilities, unreachable: true) == .refused)
}

// MARK: the room's media

@Test func aPacketIsWhatTheProtocolSays() throws {
    let audio = Data((0 ..< 960).map { UInt8($0 % 251) })
    let data = try #require(LiveRoom.Packet(sequence: 0x0102_0304_0506_0708, epoch: 3, audio: audio).data)
    #expect(data.count == 976)
    // little-endian sequence, then epoch, then the samples untouched.
    #expect([UInt8](data.prefix(16)) == [8, 7, 6, 5, 4, 3, 2, 1, 3, 0, 0, 0, 0, 0, 0, 0])
    #expect(LiveRoom.Packet(data) == LiveRoom.Packet(sequence: 0x0102_0304_0506_0708, epoch: 3, audio: audio))
    #expect(LiveRoom.Packet(data.dropLast()) == nil)
    #expect(LiveRoom.Packet(sequence: 1, audio: Data(count: 12)).data == nil)
}

@Test(arguments: [UInt64(0), .max])
func aPacketCanStartAtANonzeroOffset(sequence: UInt64) throws {
    let audio = Data(repeating: 0x32, count: 960)
    let packet = LiveRoom.Packet(sequence: sequence, epoch: .max - 8, audio: audio)
    let frame = try #require(packet.data)
    let padded = Data([0x55]) + frame + [0xAA]
    let slice = padded[1 ..< frame.count + 1]
    #expect(slice.startIndex == 1)
    let decoded = try #require(LiveRoom.Packet(slice))
    #expect(decoded == packet)
    #expect(decoded.audio.startIndex == 0)
}

@Test func onlyTheCurrentStretchOfPlaybackIsPlayed() {
    func packet(_ sequence: UInt64, _ epoch: UInt64) -> LiveRoom.Packet {
        LiveRoom.Packet(sequence: sequence, epoch: epoch, audio: Data(count: 960))
    }
    var gate = LiveRoom.Gate()
    var verdicts: [LiveRoom.Gate.Verdict] = []
    // a repeat and one that arrives late are not played; a gap is fine.
    for (sequence, epoch) in [(1, 1), (2, 1), (2, 1), (1, 1), (5, 1)] as [(UInt64, UInt64)] {
        verdicts.append(gate.admit(packet(sequence, epoch)))
    }
    #expect(verdicts == [.flushThenPlay, .play, .drop, .drop, .play])
    // the person cut in: the server says so before its next packet.
    let newer = gate.adopt(2)
    let again = gate.adopt(2)
    #expect(newer && !again)
    verdicts = [(6, 1), (7, 2), (8, 3)].map { gate.admit(packet($0.0, $0.1)) }
    #expect(verdicts == [.drop, .play, .flushThenPlay])
}

@Test func aRoomSnapshotDecodes() throws {
    let json = #"{"room":"r1","attempt":"a","generation":4,"state":"speaking","muted":false,"epoch":2,"error":null,"#
        + #""transcripts":[{"type":"transcript","id":"t1","role":"user","text":"hi","final":true}]}"#
    let s = try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(json.utf8))
    #expect(s.room == "r1" && s.generation == 4 && s.state == .speaking && s.epoch == 2 && s.error == nil)
    #expect(s.transcripts.first?.mine == true && s.transcripts.first?.final == true)
    #expect(s.state.isJoined && !s.state.isOver)
}

@Test func afterACutNothingOfTheOldStretchIsPlayed() {
    func packet(_ sequence: UInt64, _ epoch: UInt64) -> LiveRoom.Packet {
        LiveRoom.Packet(sequence: sequence, epoch: epoch, audio: Data(count: 960))
    }
    var gate = LiveRoom.Gate()
    _ = gate.admit(packet(1, 1))
    gate.cut()
    // sound of the stretch that was cut keeps arriving until the server
    // has heard: none of it plays.
    let late = [gate.admit(packet(2, 1)), gate.admit(packet(3, 1))]
    #expect(late == [.drop, .drop])
    let fresh = gate.admit(packet(4, 2))
    #expect(fresh == .flushThenPlay)
}

@Test func aPollThatSaysNothingNewIsCounted() throws {
    func answer(_ state: String, _ text: String, epoch: Int = 1) throws -> LiveRoom.Snapshot {
        let json = #"{"room":"r","generation":1,"state":"\#(state)","muted":false,"epoch":\#(epoch),"capture_epoch":0,"#
            + #""transcripts":[{"id":"t1","role":"user","text":"\#(text)","final":false}]}"#
        var snapshot = try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(json.utf8))
        // as the client notes it when the answer comes off the wire.
        snapshot.bytes = json.utf8.count
        return snapshot
    }
    var traffic = LiveRoom.Traffic()
    // the first answer is news; the same again is not, twice.
    for _ in 0 ..< 3 {
        try traffic.note(answer("listening", "hel"))
    }
    let size = try answer("listening", "hel").bytes
    #expect(traffic.polls == 3 && traffic.unchanged == 2 && traffic.bytes == 3 * size)
    // a word more, another state, a cut-in's epoch: each is a change.
    try traffic.note(answer("listening", "hello"))
    try traffic.note(answer("speaking", "hello"))
    try traffic.note(answer("speaking", "hello", epoch: 2))
    #expect(traffic.polls == 6 && traffic.unchanged == 2)
    #expect(traffic.summary == "polls=6 unchanged=2 bytes=\(traffic.bytes)")
}

/// The same status, written another way: a key order or a space more
/// changes the size of the answer, not what the room is doing.
@Test func aStatusWrittenAnotherWayIsNotNews() throws {
    func answer(_ json: String) throws -> LiveRoom.Snapshot {
        var snapshot = try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(json.utf8))
        snapshot.bytes = json.utf8.count
        return snapshot
    }
    let tight = #"{"room":"r","generation":1,"state":"listening","muted":false,"epoch":1,"transcripts":[]}"#
    let loose = #"{"state": "listening", "room": "r", "generation": 1, "epoch": 1, "muted": false, "transcripts": []}"#
    var traffic = LiveRoom.Traffic()
    try traffic.note(answer(tight))
    try traffic.note(answer(loose))
    #expect(traffic.polls == 2 && traffic.unchanged == 1)
    // what was read is still counted, at its own size.
    #expect(traffic.bytes == tight.utf8.count + loose.utf8.count)
}

/// A snapshot names its revision on a server that has one; only the short
/// `{"unchanged":true}` reads as a brief answer, never a full snapshot
/// (#1417).
@Test func aBriefStatusIsReadOnlyWhenItIsOne() throws {
    let full = #"{"room":"r","generation":1,"state":"listening","muted":false,"epoch":1,"revision":7,"transcripts":[]}"#
    let snapshot = try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(full.utf8))
    #expect(snapshot.revision == 7)
    let legacy = #"{"room":"r","generation":1,"state":"listening","muted":false,"epoch":1,"transcripts":[]}"#
    #expect(try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(legacy.utf8)).revision == nil)
    #expect(LiveRoom.isUnchanged(Data(#"{"unchanged":true}"#.utf8)))
    #expect(!LiveRoom.isUnchanged(Data(#"{"unchanged":false}"#.utf8)))
    #expect(!LiveRoom.isUnchanged(Data(full.utf8)))
}
