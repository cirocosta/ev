@testable import ev
import EvKit
import Foundation
import Testing

/// A transcript window from lines written as `t1 user final: words`.
private func window(_ lines: [String]) throws -> [LiveRoom.Line] {
    let rows = lines.map { line -> [String: Any] in
        let head = line.prefix { $0 != ":" }.split(separator: " ")
        let text = String(line.drop { $0 != ":" }.dropFirst())
        return ["id": String(head[0]), "role": String(head[1]), "text": text, "final": head.count > 2]
    }
    return try JSONDecoder().decode([LiveRoom.Line].self, from: JSONSerialization.data(withJSONObject: rows))
}

@Test func theRoomShowsTheExchangeUnderWay() throws {
    // as recorded from a real room: the person speaks, a word at a time.
    var turn = try LiveVoice.turn(window(["t1 user:Hey there! Can you"]))
    #expect(turn == LiveVoice.Turn(mine: "Hey there! Can you", voice: "", settled: false))
    // the voice answers before the person's line is final, and the window
    // lists it first.
    turn = try LiveVoice.turn(window([
        "t2 assistant: It's about",
        "t1 user final:what this is about",
    ]))
    #expect(turn == LiveVoice.Turn(
        mine: "what this is about", voice: "It's about", settled: false, line: "t2"
    ))
    turn = try LiveVoice.turn(window([
        "t1 user final:what this is about",
        "t2 assistant final: It's voice.",
    ]))
    #expect(turn.settled)
}

@Test func speakingAgainLeavesTheOldAnswerBehind() throws {
    let turn = try LiveVoice.turn(window([
        "t1 user final:first", "t2 assistant final:an answer", "t3 user:and anoth",
    ]))
    #expect(turn == LiveVoice.Turn(mine: "and anoth", voice: "", settled: false))
    // a voice that speaks first, with nothing asked.
    #expect(try LiveVoice.turn(window(["t1 assistant final:Hello."])).voice == "Hello.")
    #expect(LiveVoice.turn([]).isEmpty)
}

private func thread(_ voices: [String]) throws -> Transcript {
    var t = Transcript()
    for (i, voice) in voices.enumerated() {
        let json = #"{"seq":\#(i + 1),"time":"2026-11-22T10:00:00Z","type":"voice","voice":{\#(voice)}}"#
        try t.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    }
    return t
}

@Test func whatTheVoiceSaysIsInTheFeedUntilItsRecordIs() throws {
    let start = #""action":"start""#
    let asked = #""action":"utterance","role":"user","text":"status?","utterance_id":"t1""#
    let said = try LiveVoice.turn(window(["t1 user final:status?", "t2 assistant:All gre"]))
    // as it is said, the feed shows it: the thread has only the question.
    #expect(try LiveVoice.arriving(said, in: thread([start, asked])) == "All gre")
    // recorded, the row is the line: it is not shown twice.
    let answered = #""action":"utterance","role":"assistant","text":"All green.","utterance_id":"t2""#
    #expect(try LiveVoice.arriving(said, in: thread([start, asked, answered])) == nil)
    // the person alone has spoken: nothing of the voice's to show.
    #expect(try LiveVoice.arriving(LiveVoice.turn(window(["t1 user:sta"])), in: thread([start])) == nil)
}

/// The journal is held back across the end of one room and the start of
/// the next. The second room says its `t2` while the thread still stands
/// in the first, whose own `t2` then arrives: the second room's words
/// stay in the feed until its own record is there, and then show once.
@Test func aRoomsWordsStayUntilItsOwnRecord() throws {
    let start = #""action":"start""#
    let end = #""action":"end""#
    func line(_ id: String, _ role: String, _ text: String) -> String {
        #""action":"utterance","role":"\#(role)","text":"\#(text)","utterance_id":"\#(id)""#
    }
    let journal = [
        start, line("t1", "user", "first?"), line("t2", "assistant", "First answer."), end,
        start, line("t1", "user", "second?"), line("t2", "assistant", "Second answer."),
    ]
    // the second room of the journal, as the phone numbers it on joining.
    var said = try LiveVoice.turn(window(["t1 user final:second?", "t2 assistant:Second ans"]))
    said.room = 2
    for held in 2 ... 6 {
        let shown = try LiveVoice.arriving(said, in: thread(Array(journal[..<held])))
        #expect(shown == "Second ans", "\(held) records")
    }
    #expect(try LiveVoice.arriving(said, in: thread(journal)) == nil)
    // a poll of the room that comes late, with the line whole.
    var late = try LiveVoice.turn(window(["t1 user final:second?", "t2 assistant final:Second answer."]))
    late.room = 2
    #expect(try LiveVoice.arriving(late, in: thread(journal)) == nil)
    // without the room, the first room's `t2` is taken for this line.
    said.room = 0
    #expect(try LiveVoice.arriving(said, in: thread(Array(journal[..<3]))) == nil)
}

/// The voice finishes `t2`, its record is held, and the person starts
/// `t3`: the room's turn has moved on, and `t2` is still at the feed's
/// end, once, until its record is the row; then it is not shown twice.
@Test func aFinishedAnswerStaysUntilItsRecord() throws {
    let start = #""action":"start""#
    let asked = #""action":"utterance","role":"user","text":"status?","utterance_id":"t1""#
    let answered = #""action":"utterance","role":"assistant","text":"All green.","utterance_id":"t2""#
    var finals = LiveRoom.Finals()
    let polls = try [
        window(["t1 user final:status?", "t2 assistant:All gre"]),
        window(["t1 user final:status?", "t2 assistant final:All green."]),
        window(["t1 user final:status?", "t2 assistant final:All green.", "t3 user:and the"]),
    ]
    let held = try thread([start, asked])
    for (i, poll) in polls.enumerated() {
        finals.note(poll, room: 1)
        finals.retire(in: held)
        var said = LiveVoice.turn(poll)
        said.room = 1
        let shown = LiveVoice.arriving(said, held: finals.pending, in: held).map(\.text)
        #expect(shown == [i == 0 ? "All gre" : "All green."], "poll \(i + 1)")
    }
    // the turn alone had let it go as soon as the person spoke again.
    #expect(LiveVoice.turn(polls[2]).voice.isEmpty)
    // its record arrives: the row is the line, and nothing else shows.
    let recorded = try thread([start, asked, answered])
    var said = LiveVoice.turn(polls[2])
    said.room = 1
    #expect(LiveVoice.arriving(said, held: finals.pending, in: recorded).isEmpty)
    finals.retire(in: recorded)
    #expect(finals.pending.isEmpty)
}

@Test func whereTheComposerWasOnlyThePersonsWordsShow() {
    let exchange = [
        LiveVoice.Line(id: 1, mine: true, text: "status?"),
        LiveVoice.Line(id: 2, mine: false, text: "All green."),
    ]
    // the session answered last, and its answer is not what shows.
    #expect(LiveVoice.mine(of: exchange, heard: "") == "status?")
    #expect(LiveVoice.mine(of: exchange, heard: "and the") == "and the")
    #expect(LiveVoice.mine(of: [exchange[1]], heard: "") == nil)
}

@Test func theRoomSaysOnlyWhatTheRoomDoes() {
    // in a room with codex the session may work while the room listens:
    // the word is the room's, whatever the session does, and the feed
    // says the rest.
    #expect(VoiceRoom.status(.listening, muted: false, room: true, quiet: true) == "Say something")
    #expect(VoiceRoom.status(.listening, muted: false, room: true, quiet: false) == "Listening")
    #expect(VoiceRoom.status(.speaking, muted: false, room: true, quiet: false) == "Speaking")
    #expect(VoiceRoom.status(.speaking, muted: true, room: true, quiet: false) == "Muted")
    // on the phone the conversation itself waits on the turn, and says so.
    #expect(VoiceRoom.status(.working, muted: false, room: false, quiet: false) == "Working")
    #expect(VoiceRoom.status(.listening, muted: false, room: false, quiet: true, repeats: true) == "Say that again")
}

@Test func aGoalIsNamedByItsFirstWords() {
    #expect(GoalBar.title(of: "# Moon note plan\n\n## Objective\nCreate a file") == "Moon note plan")
    #expect(GoalBar.title(of: "\n  ship the flag  ") == "ship the flag")
    #expect(GoalBar.title(of: "**Fix** the test") == "Fix** the test")
    let working = Goal(plan: "x")
    // the step it is on, when the session keeps a plan; never a count
    // of turns, which says how many it may take and not how far it is.
    #expect(GoalBar.standing(working) == "Working toward it")
    #expect(GoalBar.standing(working.afterTurn(), step: "Run the tests") == "Working · Run the tests")
    // once it reached one, the latest milestone says most.
    var reached = working
    (reached.milestones, reached.milestone) = (3, "Triaged 12 issues")
    #expect(GoalBar.standing(reached, step: "Run the tests") == "3 milestones · Triaged 12 issues")
    #expect(GoalSheet.reached(1) == "1 milestone")
}

@Test func theListSaysWhichSessionsStillHaveAGoal() throws {
    #expect(SessionRow.goal("working") == "Goal")
    #expect(SessionRow.goal("paused") == "Goal paused")
    #expect(SessionRow.goal("blocked") == "Goal blocked")
    // reached, cleared, or never set: nothing to say.
    #expect(SessionRow.goal("complete") == nil && SessionRow.goal("cleared") == nil && SessionRow.goal("") == nil)
    let json = #"{"id":"s","status":"idle","goal":{"status":"paused","objective":"x","used":2}}"#
    #expect(try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8)).goal == "paused")
}
