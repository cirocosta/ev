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
    #expect(turn == LiveVoice.Turn(
        mine: "Hey there! Can you",
        voice: "",
        settled: false,
        mineLine: "t1",
        mineFinal: false
    ))
    // the voice answers before the person's line is final, and the window
    // lists it first.
    turn = try LiveVoice.turn(window([
        "t2 assistant: It's about",
        "t1 user final:what this is about",
    ]))
    #expect(turn == LiveVoice.Turn(
        mine: "what this is about", voice: "It's about", settled: false, line: "t2", mineLine: "t1", mineFinal: true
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
    #expect(turn == LiveVoice.Turn(mine: "and anoth", voice: "", settled: false, mineLine: "t3"))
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
    #expect(try LiveVoice.arriving(said, in: thread([start, asked]).recorded) == "All gre")
    // recorded, the row is the line: it is not shown twice.
    let answered = #""action":"utterance","role":"assistant","text":"All green.","utterance_id":"t2""#
    #expect(try LiveVoice.arriving(said, in: thread([start, asked, answered]).recorded) == nil)
    // the person alone has spoken: nothing of the voice's to show.
    #expect(try LiveVoice.arriving(LiveVoice.turn(window(["t1 user:sta"])), in: thread([start]).recorded) == nil)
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
        let shown = try LiveVoice.arriving(said, in: thread(Array(journal[..<held])).recorded)
        #expect(shown == "Second ans", "\(held) records")
    }
    #expect(try LiveVoice.arriving(said, in: thread(journal).recorded) == nil)
    // a poll of the room that comes late, with the line whole.
    var late = try LiveVoice.turn(window(["t1 user final:second?", "t2 assistant final:Second answer."]))
    late.room = 2
    #expect(try LiveVoice.arriving(late, in: thread(journal).recorded) == nil)
    // without the room, the first room's `t2` is taken for this line.
    said.room = 0
    #expect(try LiveVoice.arriving(said, in: thread(Array(journal[..<3])).recorded) == nil)
}

/// The voice finishes `t2`, its record is held, and the person starts
/// `t3`: the room's turn has moved on, and `t2` is still at the feed's
/// end, once, until its record is the row; then it is not shown twice.
@Test func aFinishedAnswerStaysUntilItsRecord() throws {
    let start = #""action":"start""#
    let asked = #""action":"utterance","role":"user","text":"status?","utterance_id":"t1""#
    let answered = #""action":"utterance","role":"assistant","text":"All green.","utterance_id":"t2""#
    var finals = LiveRoom.Finals()
    var tail = LiveRoom.Tail()
    let polls = try [
        window(["t1 user final:status?", "t2 assistant:All gre"]),
        window(["t1 user final:status?", "t2 assistant final:All green."]),
        window(["t1 user final:status?", "t2 assistant final:All green.", "t3 user:and the"]),
    ]
    try tail.show(thread([start, asked]).recorded)
    for (i, poll) in polls.enumerated() {
        tail.hold(finals.note(poll, room: 1))
        var said = LiveVoice.turn(poll)
        said.room = 1
        let shown = LiveVoice.arriving(said, tail: tail).map(\.text)
        #expect(shown == [i == 0 ? "All gre" : "All green."], "poll \(i + 1)")
    }
    // the turn alone had let it go as soon as the person spoke again.
    #expect(LiveVoice.turn(polls[2]).voice.isEmpty)
    // rows with its record show: the row is the line, and nothing else.
    try tail.show(thread([start, asked, answered]).recorded)
    var said = LiveVoice.turn(polls[2])
    said.room = 1
    #expect(LiveVoice.arriving(said, tail: tail).isEmpty)
}

/// A reconnect folds `t2`'s record before `live` publishes its row; the
/// room ends in that gap. The session holds the line throughout, and it
/// leaves in the publication that installs its row: one copy at every
/// step, the tail's or the row's (#1422).
@MainActor
@Test func aSpokenFinalStaysUntilItsRowIsPublished() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil)
    func voice(_ seq: Int, _ body: String) throws -> EvClient.StreamElement {
        let json = #"{"seq":\#(seq),"time":"2026-11-22T10:00:00Z","type":"voice","voice":{\#(body)}}"#
        return try .event(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    }
    let answered = #""action":"utterance","role":"assistant","text":"All green.","utterance_id":"t2""#
    model.receive(.connected)
    try model.receive(voice(1, #""action":"start""#))
    model.receive(liveFrame())
    func rows() -> Int {
        model.lines.count { $0.id == "voice-2" }
    }
    var said = try LiveVoice.turn(window(["t2 assistant final:All green."]))
    said.room = 1
    let copies = { rows() + LiveVoice.arriving(said, tail: model.spoken).count }
    var finals = LiveRoom.Finals()
    try model.hold(finals.note(window(["t2 assistant final:All green."]), room: 1))
    #expect(copies() == 1)

    // a reconnect replays the record: folded, not yet published.
    model.receive(.disconnected)
    model.receive(.connected)
    try model.receive(voice(2, answered))
    #expect(model.transcript.records(utterance: "t2", order: 1, room: 1))
    #expect(copies() == 1 && rows() == 0)
    // the room ends: what it said is the session's, and stays.
    said = LiveVoice.Turn()
    #expect(copies() == 1)
    model.receive(liveFrame())
    #expect(rows() == 1 && model.spoken.held.isEmpty && copies() == 1)
}

/// A room's final is held, its room ends, and the feed starts over on
/// another life of the journal, whose replay does not record the line.
/// The caption of the old life does not stay at the new feed's end
/// (#1562).
@MainActor
@Test func aStartOverDropsTheOldLifesCaptions() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil)
    func voice(_ seq: Int, _ body: String) throws -> EvClient.StreamElement {
        let json = #"{"seq":\#(seq),"time":"2026-11-22T10:00:00Z","type":"voice","voice":{\#(body)}}"#
        return try .event(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    }
    model.receive(.connected)
    try model.receive(voice(1, #""action":"start""#))
    model.receive(liveFrame())
    var finals = LiveRoom.Finals()
    try model.hold(finals.note(window(["t2 assistant final:All green."]), room: 1))
    #expect(model.spoken.held.count == 1)
    // the room ends; the journal was replaced by another life.
    model.receive(.reset)
    model.receive(.connected)
    try model.receive(voice(1, #""action":"start""#))
    model.receive(liveFrame())
    #expect(model.spoken.held.isEmpty, "no caption of the old life")
    #expect(!model.lines.contains { $0.id == "voice-2" }, "and no row of it")
}

@MainActor
@Test func aDelayedRoomCannotRetireAnotherRoomsIdenticalLine() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil)
    func event(_ seq: Int, _ room: String, _ action: String) throws -> EvClient.StreamElement {
        let line = action == "utterance" ? #", "utterance_id":"t1","role":"assistant","text":"Okay""# : ""
        let voice = #"{"action":"\#(action)","room":"\#(room)","generation":1\#(line)}"#
        let json = #"{"seq":\#(seq),"time":"2026-11-22T10:00:00Z","type":"voice","voice":\#(voice)}"#
        return try .event(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    }
    let snapshot = try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(#"""
    {"room":"B","generation":1,"state":"ready","transcripts":[
      {"id":"t1","role":"assistant","text":"Okay","final":true}
    ]}
    """#.utf8))
    var finals = LiveRoom.Finals()
    model.hold(finals.note(snapshot.transcripts, room: 1, identity: snapshot.identity))
    var said = LiveVoice.turn(snapshot.transcripts)
    said.identity = snapshot.identity
    #expect(LiveVoice.arriving(said, tail: model.spoken).map(\.text) == ["Okay"])

    // A started before the phone began following B. Same line ID and words.
    model.receive(.connected)
    try model.receive(event(1, "A", "start"))
    try model.receive(event(2, "A", "utterance"))
    try model.receive(event(3, "A", "end"))
    try model.receive(event(4, "B", "start"))
    model.receive(liveFrame())
    #expect(model.lines.contains { $0.id == "voice-2" })
    #expect(LiveVoice.arriving(said, tail: model.spoken).map(\.text) == ["Okay"])

    model.receive(.disconnected)
    model.receive(.connected)
    try model.receive(event(5, "B", "utterance"))
    let key = LiveRoom.LineKey(room: snapshot.identity, id: "t1")
    #expect(model.transcript.records(key, through: model.transcript.recorded.latestNamed))
    #expect(!model.showsSpokenRow(key))
    #expect(!model.lines.contains { $0.id == "voice-5" })
    #expect(LiveVoice.arriving(said, tail: model.spoken, named: model.showsSpokenRow).map(\.text) == ["Okay"])
    model.receive(liveFrame())
    #expect(model.lines.contains { $0.id == "voice-5" })
    #expect(model.showsSpokenRow(key))
    #expect(LiveVoice.arriving(said, tail: model.spoken, named: model.showsSpokenRow).isEmpty)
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
    #expect(GoalBar.title(of: "\u{2028}###\u{0085} _Plan title_\r\nNext") == "Plan title")
    let onlyDecoration = "###\r\n ** \n"
    #expect(GoalBar.title(of: onlyDecoration) == onlyDecoration)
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

/// The person's words show at the feed's end as they speak, named by
/// their room's line: a repeated "Okay" is a second line, the final one
/// stays while the journal is held, even once the voice answers and the
/// room forgets the exchange, and goes once its own row publishes.
@Test
func spokenWordsAreHeldByTheirLineUntilTheirRowPublishes() {
    let room = LiveRoom.Identity(room: "r1", generation: 1)
    var published: Set<LiveRoom.LineKey> = [LiveRoom.LineKey(room: room, id: "t1")]
    let named = { (key: LiveRoom.LineKey) in published.contains(key) }

    // "Okay" was said and its row (t1) is visible; the person says
    // "Okay" again, as line t3: shown as it is said, not yet held.
    var said = LiveVoice.Turn(mine: "Okay", settled: false, identity: room, mineLine: "t3")
    var held = LiveVoice.holding([], said: said, named: named)
    #expect(held.isEmpty && LiveVoice.speaking(held: held, said: said, named: named).map(\.text) == ["Okay"])

    // it is final; the voice starts answering before the journal catches up.
    said.mineFinal = true
    said.voice = "Sure"
    said.line = "t4"
    held = LiveVoice.holding(held, said: said, named: named)
    #expect(held.map(\.key.id) == ["t3"])

    // the room forgets the exchange; the final line is still held.
    held = LiveVoice.holding(held, said: LiveVoice.Turn(), named: named)
    #expect(LiveVoice.speaking(held: held, said: LiveVoice.Turn(), named: named).map(\.key.id) == ["t3"])

    // the journal catches up: the row for t3 publishes, and the bubble goes.
    published.insert(LiveRoom.LineKey(room: room, id: "t3"))
    held = LiveVoice.holding(held, said: said, named: named)
    #expect(held.isEmpty)
}

/// A partial line whose room drops before it is final leaves nothing
/// behind: it was never held, so no phantom bubble waits for a row that
/// will not come. Failed deliveries cannot grow the backlog past its cap.
@Test
func anAbandonedPartialLeavesNoBubble() {
    let room = LiveRoom.Identity(room: "r1", generation: 1)
    let none = { (_: LiveRoom.LineKey) in false }
    let partial = LiveVoice.Turn(mine: "Can you", settled: false, identity: room, mineLine: "t1")
    let held = LiveVoice.holding([], said: partial, named: none)
    // the room ends: `said` resets, and the partial goes with it.
    #expect(LiveVoice.speaking(held: held, said: LiveVoice.Turn(), named: none).isEmpty)

    var backlog: [LiveVoice.Spoken] = []
    for i in 1 ... 20 {
        let final = LiveVoice.Turn(mine: "line \(i)", settled: true, identity: room, mineLine: "t\(i)", mineFinal: true)
        backlog = LiveVoice.holding(backlog, said: final, named: none)
    }
    #expect(backlog.count == 8 && backlog.last?.key.id == "t20")
}

/// An older line finishes in the same snapshot where a newer one is
/// being said: the older stays held while the newer grows, and its row
/// publishing takes away only that line.
@Test
func anOlderFinalStaysWhileANewerLineGrows() throws {
    let room = LiveRoom.Identity(room: "r1", generation: 1)
    var published: Set<LiveRoom.LineKey> = []
    let named = { (key: LiveRoom.LineKey) in published.contains(key) }
    func said(_ lines: [String]) throws -> LiveVoice.Turn {
        let lines = try window(lines)
        var turn = LiveVoice.turn(lines)
        turn.identity = room
        turn.mineFinals = LiveVoice.finals(lines, identity: room)
        return turn
    }

    // snapshot 1: t1 is being said.
    var held = try LiveVoice.holding([], said: said(["t1 user:Open the"]), named: named)
    #expect(held.isEmpty)

    // snapshot 2: t1 is final and t3 already grows.
    var turn = try said(["t1 user final:Open the diff", "t3 user:and"])
    held = LiveVoice.holding(held, said: turn, named: named)
    #expect(LiveVoice.speaking(held: held, said: turn, named: named).map(\.key.id) == ["t1", "t3"])

    // t3 grows; t1 stays.
    turn = try said(["t1 user final:Open the diff", "t3 user:and comment"])
    held = LiveVoice.holding(held, said: turn, named: named)
    #expect(LiveVoice.speaking(held: held, said: turn, named: named).map(\.text) == ["Open the diff", "and comment"])

    // t1's row publishes: only t1 goes.
    published.insert(LiveRoom.LineKey(room: room, id: "t1"))
    held = LiveVoice.holding(held, said: turn, named: named)
    #expect(LiveVoice.speaking(held: held, said: turn, named: named).map(\.key.id) == ["t3"])
}

/// A room that does not name its lines shows no bubble: words alone
/// cannot tell a repeat from the line already shown.
@Test
func unnamedLinesShowNoBubble() {
    let said = LiveVoice.Turn(mine: "Okay", settled: false)
    #expect(LiveVoice.speaking(held: [], said: said, named: { _ in false }).isEmpty)
}
