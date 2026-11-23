@testable import ev
import EvKit
import Foundation
import Testing

/// Samples as the room's wire carries them.
private func sound(_ values: [Int16]) -> Data {
    values.withUnsafeBufferPointer { Data(buffer: $0) }
}

private func played(_ playout: Playout, _ count: Int) -> [Int16] {
    var out = [Float](repeating: -1, count: count)
    _ = out.withUnsafeMutableBufferPointer { playout.read(into: $0.baseAddress!, count: count) }
    return out.map { Int16(($0 * 32768).rounded()) }
}

@Test func whatArrivesIsPlayedInOrderThenSilence() {
    let playout = Playout()
    playout.write(sound([100, 200, 300]))
    playout.write(sound([400]))
    #expect(played(playout, 2) == [100, 200])
    #expect(played(playout, 4) == [300, 400, 0, 0])
    #expect(playout.waiting == 0)
}

@Test func soundThatWaitedTooLongIsSkippedNotPlayedLate() {
    let playout = Playout()
    // more than the room holds: the oldest goes.
    playout.write(sound([Int16](repeating: 1, count: Playout.most)))
    playout.write(sound([2, 2, 2]))
    #expect(playout.waiting == Playout.most)
    let all = played(playout, Playout.most)
    #expect(all.first == 1 && all.suffix(3) == [2, 2, 2])
}

@Test func aCutInDropsWhatWaits() {
    let playout = Playout()
    playout.write(sound([5, 6, 7]))
    playout.flush()
    #expect(played(playout, 2) == [0, 0])
}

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
