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
    #expect(kinds == ["notice: Live voice", "me: how are the tests", "it: All green.", "notice: Live voice ended · 3s"])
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

@Test func aRoomWithNothingInItLeavesNothing() throws {
    var t = try folded([voice("start")])
    let end = #"{"seq":2,\#(voice("end"))}"#
    #expect(try t.apply(JSONDecoder().decode(Event.self, from: Data(end.utf8))) == .rows)
    #expect(t.items.isEmpty)
    #expect(t.touched == 0)
    // two that said something are two: nothing in the journal says that
    // the second is the first come back.
    let two = try folded([
        voice("start"), line("t1", "user", "a"), voice("end"),
        voice("start"), line("t1", "user", "b"),
    ])
    #expect(two.items.count == 5)
}

@Test func aRequestIsItsLineHoweverTheRecordsPadIt() throws {
    let room = #""room":"r","generation":1,"utterance_id":"t1""#
    func heard(_ text: String) -> String {
        #""type":"voice","voice":{"action":"utterance","role":"user","text":"\#(text)",\#(room)}"#
    }
    let t = try folded([
        voice("start"), heard(" run the tests"),
        asked("i1", wrapped: "context", human: " run the tests"),
    ])
    #expect(spoken(t) == ["sent: run the tests"])
    // heard better later, it stays the one message, in the words it was sent.
    let late = try folded([
        voice("start"), heard(" run the tests"), asked("i1", wrapped: "context", human: " run the tests"),
        heard("run the test"),
    ])
    #expect(spoken(late) == ["sent: run the tests"])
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
    let published = t.latestNamedVoice
    let stale = LiveRoom.LineKey(room: LiveRoom.Identity(room: "B", generation: 2), id: "t1")
    #expect(!t.records(stale, through: published))
    let room = LiveRoom.Identity(room: "B", generation: 1)
    let current = LiveRoom.LineKey(room: room, id: "t1")
    #expect(t.records(current, through: published))
    #expect(t.voiceKeys.contains(current))
    #expect(!t.voiceKeys.contains(stale))
    #expect(!t.records(current, through: 2))
    #expect(!t.records(LiveRoom.LineKey(room: room, id: ""), through: published))
    let legacy = try folded([voice("start"), voice("utterance", "assistant", "Okay")])
    #expect(spoken(legacy) == ["said: Okay"])
    #expect(!legacy.records(current, through: legacy.latestNamedVoice))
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

@Test func twoUnnamedRepliesInTheSameWordsAreTwoHistoricalRows() throws {
    let t = try folded([
        voice("start"), voice("utterance", "assistant", "Okay."),
        voice("utterance", "assistant", "Okay."),
    ])
    #expect(spoken(t) == ["said: Okay.", "said: Okay."])
}

@Test func aFinishedLineIsHeldUntilItsRowShows() throws {
    let room = LiveRoom.Identity(room: "a", generation: 1)
    let key = LiveRoom.LineKey(room: room, id: "t2")
    func window(_ final: Bool) throws -> [LiveRoom.Line] {
        try JSONDecoder().decode([LiveRoom.Line].self, from: Data(#"""
        [{"id":"t1","role":"user","text":"first?","final":true},
         {"id":"t2","role":"assistant","text":"Okay.","final":\#(final)}]
        """#.utf8))
    }
    var finals = LiveRoom.Finals()
    var tail = LiveRoom.Tail()
    try #expect(finals.note(window(false), room: room).isEmpty)
    let finished = try finals.note(window(true), room: room)
    tail.hold(finished) { _ in .pending }
    #expect(tail.held.map(\.key) == [key])
    try #expect(finals.note(window(true), room: room).isEmpty)
    tail.show(through: 6) { $0 == key ? .recorded : .pending }
    #expect(tail.shownThrough == 6 && tail.held.isEmpty)
    tail.hold(finished) { $0 == key ? .recorded : .pending }
    #expect(tail.held.isEmpty)

    var both = LiveRoom.Finals()
    let preview = try both.note(window(false), room: room, bothSides: true)
    #expect(preview.map(\.text) == ["first?"])
    #expect(preview.first?.mine == true)
    let answer = try both.note(window(true), room: room, bothSides: true)
    #expect(answer == finished)
}

@Test func aStalledJournalHoldsOnlyOneCaptionWindow() {
    let room = LiveRoom.Identity(room: "r", generation: 1)
    var tail = LiveRoom.Tail()
    for index in 1 ... 70 {
        let key = LiveRoom.LineKey(room: room, id: "t\(index)")
        tail.hold([.init(key: key, text: "unpublished")]) { _ in .pending }
    }
    #expect(tail.held.count == 64)
    #expect(tail.held.first?.key.id == "t7")
    #expect(tail.held.last?.key.id == "t70")
    #expect(tail.warning == nil)
    var complete = tail
    complete.show(through: 71) { _ in .recorded }
    #expect(!complete.watching && complete.warning == nil)
    // The missing row is one of the six whose text was evicted.
    tail.show(through: 71) { $0.id == "t2" ? .missing : .recorded }
    #expect(tail.held.isEmpty && tail.warning == .missing)
    tail.show(through: 72) { _ in .recorded }
    #expect(!tail.watching && tail.warning == nil)
}

@Test func anOverflowOfUnconfirmedKeysDoesNotClaimAWriteFailed() {
    let room = LiveRoom.Identity(room: "r", generation: 1)
    var tail = LiveRoom.Tail()
    for index in 1 ... 129 {
        let key = LiveRoom.LineKey(room: room, id: "t\(index)")
        tail.hold([.init(key: key, text: "unpublished")]) { _ in .pending }
    }
    #expect(tail.warning == .unverified)
    tail.show(through: 130) { _ in .recorded }
    #expect(!tail.watching && tail.warning == .unverified)
    tail.dismissWarning()
    #expect(tail.warning == nil)
}
