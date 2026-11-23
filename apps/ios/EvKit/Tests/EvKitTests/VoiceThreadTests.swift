@testable import EvKit
import Foundation
import Testing

private func folded(_ lines: [String]) throws -> Transcript {
    var t = Transcript()
    for (i, line) in lines.enumerated() {
        let json = #"{"seq":\#(i + 1),"time":"2026-11-22T10:00:0\#(i % 10)Z",\#(line)}"#
        try t.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    }
    return t
}

private func taken(_ id: String) -> String {
    #""type":"message","message":{"role":"user","text":"said","input":"\#(id)"}"#
}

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
    #expect(!t.records(voice: "All gre", utterance: "t2"))
    // recorded: the feed's row is the line now, whatever the preview said.
    t = try folded([voice("start"), line("t1", "user", "how are the tests"), line("t2", "assistant", "All green.")])
    #expect(t.records(voice: "All gre", utterance: "t2"))
    // the same words under another name are another line, not yet here.
    #expect(!t.records(voice: "All green.", utterance: "t4"))
    // another room's names start over.
    t = try folded([voice("start"), line("t2", "assistant", "All green."), voice("end"), voice("start")])
    #expect(!t.records(voice: "All green.", utterance: "t2"))
}

@Test func aServerThatNamesNoLinesIsMatchedByTheLastWords() throws {
    let t = try folded([
        voice("start"), voice("utterance", "assistant", "Earlier."), voice("end"),
        voice("start"), voice("utterance", "user", "status?"), voice("utterance", "assistant", "All green."),
    ])
    #expect(t.records(voice: "All green.", utterance: "t2"))
    // still being said, or said in a room before this one.
    #expect(!t.records(voice: "All gre", utterance: "t2"))
    #expect(!t.records(voice: "Earlier.", utterance: "t2"))
}
