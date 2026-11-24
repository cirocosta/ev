@testable import EvKit
import Foundation
import Testing

// MARK: live voice in the thread

private func voice(_ action: String, _ role: String = "", _ text: String = "") -> String {
    #""type":"voice","voice":{"action":"\#(action)","role":"\#(role)","text":"\#(text)","by":"c1"}"#
}

private func asked(_ id: String, wrapped: String, human: String) -> String {
    #""type":"input","input":{"id":"\#(id)","text":"\#(wrapped)","mode":"steer","#
        + #""voice":{"request":"d1","human":"\#(human)","revision":1}}"#
}

@Test func whatIsSaidInTheRoomIsPartOfTheThread() throws {
    let t = try folded([
        voice("start"), voice("utterance", "user", "how are the tests"),
        voice("utterance", "assistant", "All green."), voice("end"),
    ])
    let kinds = t.items.map { item -> String in
        switch item.kind {
        case let .spoken(s): "\(s.mine ? "me" : "it"): \(s.text)"
        case let .notice(n): "notice: \(n)"
        default: "other"
        }
    }
    #expect(kinds == ["notice: Live voice", "me: how are the tests", "it: All green.", "notice: Live voice ended"])
}

@Test func aSpokenRequestShowsTheWordsSaidOnce() throws {
    // the server writes the line as said, then the request it became,
    // whose text is wrapped for the model: one message, in the person's words.
    let t = try folded([
        voice("start"), voice("utterance", "user", "fix the flaky test"),
        asked("i1", wrapped: "Live voice delegation context (voice request d1)", human: "fix the flaky test"),
        taken("i1"),
    ])
    #expect(t.items.count == 2)
    guard case let .user(u) = t.items[1].kind else {
        Issue.record("the request is a message of the person's")
        return
    }
    #expect(u.input.text == "fix the flaky test")
    #expect(u.input.from == "voice")
    guard case .delivered = u.state else {
        Issue.record("the message that took it still finds it")
        return
    }
}

@Test func everyBoundaryOfARoomShows() throws {
    // nothing in the journal says a room that follows an ended one is the
    // same room come back.
    let t = try folded([voice("start"), voice("end"), voice("start"), voice("utterance", "user", "still there?")])
    #expect(t.items.count == 4)
}

private func line(_ id: String, _ role: String, _ text: String) -> String {
    #""type":"voice","voice":{"action":"utterance","role":"\#(role)","text":"\#(text)","utterance_id":"\#(id)"}"#
}

private func spoken(_ t: Transcript) -> [String] {
    t.items.compactMap { item in
        switch item.kind {
        case let .spoken(s): "said: \(s.text)"
        case let .user(u): "sent: \(u.input.text)"
        default: nil
        }
    }
}

@Test func aLineIsItselfByItsNameNotItsWords() throws {
    // the same words twice are two lines; the same name twice is one,
    // corrected where it stands.
    let t = try folded([
        voice("start"), line("t1", "user", "yes"), line("t2", "assistant", "Which one?"), line("t3", "user", "yes"),
        line("t2", "assistant", "Which one, the first?"),
    ])
    #expect(spoken(t) == ["said: yes", "said: Which one, the first?", "said: yes"])
    // another room's names start over.
    let two = try folded([
        voice("start"),
        line("t1", "user", "one"),
        voice("end"),
        voice("start"),
        line("t1", "user", "two"),
    ])
    #expect(spoken(two) == ["said: one", "said: two"])
}

@Test func namedVoiceLinesAreCorrectedByRoomGenerationAndID() throws {
    func named(_ room: String, _ generation: Int, _ text: String) -> String {
        #""type":"voice","voice":{"action":"utterance","role":"assistant","text":"\#(text)","# +
            #""room":"\#(room)","generation":\#(generation),"utterance_id":"t1"}"#
    }
    let t = try folded([
        line("t1", "assistant", "legacy"),
        named("A", 1, "Okay"), named("B", 1, "Okay"), named("A", 2, "Okay"),
        named("A", 1, "corrected"),
    ])
    #expect(spoken(t) == ["said: legacy", "said: corrected", "said: Okay", "said: Okay"])
    let published = t.recorded.latestNamed
    let stale = LiveRoom.LineKey(room: LiveRoom.Identity(room: "B", generation: 2), id: "t1")
    #expect(!t.records(stale, through: published))
    let room = LiveRoom.Identity(room: "B", generation: 1)
    let current = LiveRoom.LineKey(room: room, id: "t1")
    #expect(t.records(current, through: published))
    #expect(!t.records(current, through: 2))
    #expect(!t.records(LiveRoom.LineKey(room: room, id: ""), through: published))
    let legacy = try folded([voice("start"), voice("utterance", "assistant", "Okay")])
    #expect(legacy.recorded.records(utterance: "t1", order: 1, room: 1))
    #expect(!legacy.records(current, through: legacy.recorded.latestNamed))
}

@Test func aRequestIsItsLineOnlyRightAfterIt() throws {
    let request = asked("i1", wrapped: "Live voice delegation context", human: "run the tests")
    let adjacent = try folded([voice("start"), line("t1", "user", "run the tests"), request])
    #expect(spoken(adjacent) == ["sent: run the tests"])
    // with a row between, both stay: no guessing by words.
    let apart = try folded([
        voice("start"),
        line("t1", "user", "run the tests"),
        line("t2", "assistant", "Sure."),
        request,
    ])
    #expect(spoken(apart) == ["said: run the tests", "said: Sure.", "sent: run the tests"])
}

// MARK: what the voice says now, and the thread

@Test func theThreadKnowsWhichLineOfTheVoiceItHas() throws {
    // the room previews t2 as it is said; the thread has only the person's.
    var t = try folded([voice("start"), line("t1", "user", "how are the tests")])
    #expect(!t.records(utterance: "t2", order: 1))
    // recorded: the feed's row is the line now, whatever the preview said.
    t = try folded([voice("start"), line("t1", "user", "how are the tests"), line("t2", "assistant", "All green.")])
    #expect(t.records(utterance: "t2", order: 1))
    // the same words under another name are another line, not yet here.
    #expect(!t.records(utterance: "t4", order: 1))
    // another room's names start over.
    t = try folded([voice("start"), line("t2", "assistant", "All green."), voice("end"), voice("start")])
    #expect(!t.records(utterance: "t2", order: 1))
}

/// Two rooms, the journal held back across the end of the first and the
/// start of the second: the second room's snapshot says its `t2` while
/// the thread still stands in the first, whose own `t2` then arrives.
/// A room's line is matched only in the thread's record of that room.
@Test func aLineIsMatchedOnlyInItsOwnRoom() throws {
    let journal = [
        voice("start"), line("t1", "user", "first question"),
        // held back from here on.
        line("t2", "assistant", "First answer."), voice("end"),
        voice("start"), line("t1", "user", "second question"), line("t2", "assistant", "Second answer."),
    ]
    var opening = LiveRoom.Opening()
    // room A, opened with nothing in the thread, and joined.
    opening.begin(after: Transcript().rooms)
    #expect(opening.ordinal == 1)
    opening.join()
    // the journal stops after A's question; A ends and B opens.
    var held = try folded(Array(journal[..<2]))
    #expect(held.rooms == 1)
    opening.begin(after: held.rooms)
    let b = opening.ordinal
    #expect(b == 2)
    opening.join()

    // B says its t2: the thread has no line of that name yet.
    #expect(!held.records(utterance: "t2", order: 1, room: b))
    // A's t2 arrives. it is A's line: B's is still only being said.
    held = try folded(Array(journal[..<3]))
    #expect(!held.records(utterance: "t2", order: 1, room: b))
    // as it is in A's own room, for a snapshot of A that comes late.
    #expect(held.records(utterance: "t2", order: 1, room: 1))
    // A's end, B's start and B's question: B's answer is not recorded yet.
    for count in 4 ... 6 {
        held = try folded(Array(journal[..<count]))
        #expect(!held.records(utterance: "t2", order: 1, room: b), "\(count) records")
    }
    // B's own t2: its row is the line now, and a late poll of the room
    // that still lists it shows nothing beside the row.
    held = try folded(journal)
    #expect(held.rooms == 2)
    #expect(held.records(utterance: "t2", order: 1, room: b))
    #expect(spoken(held).filter { $0.hasSuffix("Second answer.") }.count == 1)
}

/// The journal can be held back before the first room's own start: the
/// second room is still the one after the room the phone joined, not the
/// first start the thread comes to show. A room that never asked the
/// server recorded no start, and is not counted.
@Test func aRoomOpensAfterTheRoomsThePhoneJoined() {
    var opening = LiveRoom.Opening()
    opening.begin(after: 0)
    opening.join()
    opening.begin(after: 0)
    #expect(opening.ordinal == 2)
    // this one fails before it asks the server; the next takes its place.
    opening.begin(after: 0)
    #expect(opening.ordinal == 2)
    // rooms of other clients, as the thread shows them, count as well.
    opening.join()
    opening.begin(after: 5)
    #expect(opening.ordinal == 6)
}

/// Room A is admitted and its server records its start, but the person
/// ends it before the phone sees it ready or sees that start; B joins.
/// A-start, A-end and B-start then reach the phone: B's reply, held with
/// no record of B's in the journal, is not taken as recorded (#1422).
@Test func aRoomStartedUnseenDoesNotRetireTheNextRoomsLines() throws {
    var opening = LiveRoom.Opening()
    opening.begin(after: 0)
    opening.asked()
    opening.begin(after: 0)
    opening.join()
    let b = (room: opening.ordinal, doubt: opening.doubt)
    #expect(b == (1, 1), "B is room 1 or room 2")
    let journal = [voice("start"), voice("end"), voice("start"), line("t1", "user", "and?")]
    for count in 1 ... journal.count {
        let held = try folded(Array(journal[..<count]))
        #expect(!held.records(utterance: "t2", order: 1, room: b.room, doubt: b.doubt), "\(count) records")
    }
    // B's own line: in the newest room it can be, found by its name.
    let answered = try folded(journal + [line("t2", "assistant", "Done.")])
    #expect(answered.records(utterance: "t2", order: 1, room: b.room, doubt: b.doubt))
    // a room after every room B can be: B's lines are all there.
    let after = try folded(journal + [voice("end"), voice("start")])
    #expect(after.records(utterance: "t9", order: 9, room: b.room, doubt: b.doubt))

    // what remains: had A recorded no start, B is room 1 and the thread
    // never reaches room 2 while B lasts. B's line is then held beside
    // its row: shown twice rather than lost.
    let alone = try folded([voice("start"), line("t2", "assistant", "Done.")])
    #expect(!alone.records(utterance: "t2", order: 1, room: b.room, doubt: b.doubt))
    // an attempt that never asked the server adds no doubt.
    var quiet = LiveRoom.Opening()
    quiet.begin(after: 0)
    quiet.begin(after: 0)
    #expect(quiet.ordinal == 1 && quiet.doubt == 0)
}

/// A room's transcript window, as its server lists it: `id role final`.
private func window(_ lines: [String]) throws -> [LiveRoom.Line] {
    let rows = lines.map { line -> [String: Any] in
        let part = line.split(separator: " ")
        return ["id": String(part[0]), "role": String(part[1]), "text": "Okay.", "final": part.count > 2]
    }
    return try JSONDecoder().decode([LiveRoom.Line].self, from: JSONSerialization.data(withJSONObject: rows))
}

/// A server that names no lines in the journal, and a voice that says
/// "Okay." twice: the second is its own line, not yet in the thread while
/// its record is held, and there once it arrives.
@Test func twoRepliesInTheSameWordsAreTwoLines() throws {
    let journal = [
        voice("start"), voice("utterance", "user", "first?"), voice("utterance", "assistant", "Okay."),
        voice("utterance", "user", "second?"),
        // held back.
        voice("utterance", "assistant", "Okay."),
    ]
    // the room's window names its lines its own way.
    var finals = LiveRoom.Finals()
    try finals.note(window(["i1 user final", "i2 assistant final", "i3 user final", "i4 assistant"]), room: 1)
    #expect(finals.place(of: "i2") == 1)
    // still being said: it would be the next.
    #expect(finals.place(of: "i4") == 2)
    try finals.note(window(["i1 user final", "i2 assistant final", "i3 user final", "i4 assistant final"]), room: 1)
    #expect(finals.place(of: "i4") == 2)

    let held = try folded(Array(journal[..<4]))
    #expect(held.records(utterance: "i2", order: finals.place(of: "i2"), room: 1))
    #expect(!held.records(utterance: "i4", order: finals.place(of: "i4"), room: 1))
    let whole = try folded(journal)
    #expect(whole.records(utterance: "i4", order: finals.place(of: "i4"), room: 1))
}

/// The voice finishes `t2` and the person starts `t3` while `t2`'s record
/// is held: the line stays held until rows with its record show, then
/// goes, and the same line seen again is not held again.
@Test func aFinishedLineIsHeldUntilItsRowShows() throws {
    func named(_ lines: [String]) throws -> [LiveRoom.Line] {
        try window(lines).enumerated().map { i, line in
            var line = line
            line.text = ["first?", "Okay.", "and then"][i]
            return line
        }
    }
    let journal = [voice("start"), line("t1", "user", "first?"), line("t2", "assistant", "Okay.")]
    var finals = LiveRoom.Finals()
    var tail = LiveRoom.Tail()
    try #expect(finals.note(named(["t1 user final", "t2 assistant"]), room: 1).isEmpty, "still being said")
    try tail.hold(finals.note(named(["t1 user final", "t2 assistant final"]), room: 1))
    // the person speaks again: the room's turn moves on, the line stays.
    try #expect(finals.note(named(["t1 user final", "t2 assistant final", "t3 user"]), room: 1).isEmpty)
    try tail.show(folded(Array(journal[..<2])).recorded)
    #expect(tail.held == [LiveRoom.Finals.Said(id: "t2", text: "Okay.", order: 1, room: 1)])
    // rows with its record show: the row is the line, and nothing is held.
    try tail.show(folded(journal).recorded)
    #expect(tail.held.isEmpty)
    try #expect(finals.note(named(["t1 user final", "t2 assistant final", "t3 user final"]), room: 1).isEmpty)
    // a line the rows on screen already have is not held at all.
    tail.hold([LiveRoom.Finals.Said(id: "t2", text: "Okay.", order: 1, room: 1)])
    #expect(tail.held.isEmpty)
}

/// A reconnect folds `t2`'s record into the thread before its rows are
/// published at `live`; a status poll and the room's end come in that
/// gap. The line is held throughout, and leaves only in the publication
/// that shows its row: one copy on screen at every step (#1422).
@Test func aFinalStaysUntilItsRowIsPublished() throws {
    let journal = [voice("start"), line("t1", "user", "first?"), line("t2", "assistant", "Okay.")]
    var tail = LiveRoom.Tail()
    let published = try folded(Array(journal[..<2]))
    tail.show(published.recorded)
    var finals = LiveRoom.Finals()
    try tail.hold(finals.note(window(["t1 user final", "t2 assistant final"]), room: 1))
    func copies(_ rows: Transcript) -> Int {
        tail.held.count + (rows.records(utterance: "t2", order: 1, room: 1) ? 1 : 0)
    }
    #expect(copies(published) == 1)
    // folded, not published: the thread has it, the rows do not.
    let folded = try folded(journal)
    #expect(folded.records(utterance: "t2", order: 1, room: 1))
    // a status poll that lists the line again, and the room's end, hold
    // nothing new and let nothing go.
    try tail.hold(finals.note(window(["t1 user final", "t2 assistant final"]), room: 1))
    #expect(copies(published) == 1)
    // `live`: the rows and the tail change together.
    tail.show(folded.recorded)
    #expect(copies(folded) == 1 && tail.held.isEmpty)
}

@Test func aServerThatNamesNoLinesIsMatchedByOrder() throws {
    let t = try folded([
        voice("start"), voice("utterance", "assistant", "Earlier."), voice("end"),
        voice("start"), voice("utterance", "user", "status?"), voice("utterance", "assistant", "All green."),
    ])
    // the room's first line of the voice is there, its second not yet:
    // what the room before said counts for that room only.
    #expect(t.records(utterance: "", order: 1))
    #expect(!t.records(utterance: "", order: 2))
    #expect(!t.records(utterance: "", order: 0))
    // a room the thread has not come to yet has nothing here; one it
    // has passed has all its lines.
    #expect(t.records(utterance: "", order: 1, room: 2))
    #expect(!t.records(utterance: "", order: 1, room: 3))
    #expect(t.records(utterance: "", order: 5, room: 1))
}
