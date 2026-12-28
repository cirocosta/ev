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

private func voiceFrame(_ seq: Int, _ room: LiveRoom.Identity, _ body: String) throws -> EvClient.StreamElement {
    let voice = #"{\#(body),"room":"\#(room.room)","generation":\#(room.generation)}"#
    let json = #"{"seq":\#(seq),"time":"2026-11-22T10:00:00Z","type":"voice","voice":\#(voice)}"#
    return try .event(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
}

@Test func whatTheVoiceSaysIsInTheFeedUntilItsRecordIs() throws {
    let room = LiveRoom.Identity(room: "a", generation: 1)
    let key = LiveRoom.LineKey(room: room, id: "t2")
    let other = LiveRoom.LineKey(room: LiveRoom.Identity(room: "a", generation: 2), id: "t2")
    var said = try LiveVoice.turn(window(["t1 user final:status?", "t2 assistant:All gre"]))
    said.identity = room
    let tail = LiveRoom.Tail()
    #expect(LiveVoice.arriving(said, tail: tail) { $0 == other }.map(\.text) == ["All gre"])
    #expect(LiveVoice.arriving(said, tail: tail) { $0 == key }.isEmpty)
}

@Test func aFinishedAnswerStaysWhenThePersonSpeaksAgain() throws {
    let room = LiveRoom.Identity(room: "a", generation: 1)
    let key = LiveRoom.LineKey(room: room, id: "t2")
    let polls = try [
        window(["t1 user final:status?", "t2 assistant:All gre"]),
        window(["t1 user final:status?", "t2 assistant final:All green."]),
        window(["t1 user final:status?", "t2 assistant final:All green.", "t3 user:and the"]),
    ]
    var finals = LiveRoom.Finals()
    var tail = LiveRoom.Tail()
    for (i, poll) in polls.enumerated() {
        tail.hold(finals.note(poll, room: room)) { _ in .pending }
        var said = LiveVoice.turn(poll)
        said.identity = room
        let shown = LiveVoice.arriving(said, tail: tail) { _ in false }.map(\.text)
        #expect(shown == [i == 0 ? "All gre" : "All green."], "poll \(i + 1)")
    }
    let said = LiveVoice.turn(polls[2])
    #expect(said.voice.isEmpty)
    tail.show(through: 3) { $0 == key ? .recorded : .pending }
    #expect(LiveVoice.arriving(said, tail: tail) { $0 == key }.isEmpty)
}

/// A reconnect folds a keyed final before it publishes the matching row.
/// The first final poll and the room's end can both happen in that gap.
@MainActor
@Test func aSpokenFinalStaysUntilItsRowIsPublished() async throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil)
    let link = FakeLink()
    let live = LiveVoice { _, session, _ in
        CodexRoom(link: link, session: session, sound: FakeSound(), every: .milliseconds(20)) { true }
    }
    defer { live.end() }
    let room = LiveRoom.Identity(room: "r", generation: 1)
    let key = LiveRoom.LineKey(room: room, id: "t2")
    let answered = #""action":"utterance","role":"assistant","text":"All green.","utterance_id":"t2""#
    model.receive(.connected)
    try model.receive(voiceFrame(1, room, #""action":"start""#))
    model.receive(liveFrame())
    func previews() -> [String] {
        LiveVoice.arriving(live.said, tail: model.spoken, named: model.settledCaption).map(\.text)
    }

    try link.captions(window(["t2 assistant:All gre"]))
    live.start(room: client, session: "s", hold: model.hold, report: { Issue.record("\($0)") })
    await until("the partial snapshot is visible") { previews() == ["All gre"] }
    #expect(live.said.identity == room && model.spoken.held.isEmpty)

    model.receive(.disconnected)
    model.receive(.connected)
    try model.receive(voiceFrame(2, room, answered))
    #expect(model.transcript.records(key, through: model.transcript.latestNamedVoice))
    #expect(!model.settledCaption(key))

    try link.captions(window(["t2 assistant final:All green."]))
    await until("the first final poll is held during replay") { model.spoken.held.map(\.key) == [key] }
    #expect(previews() == ["All green."] && !model.lines.contains { $0.id == "voice-2" })
    live.end()
    #expect(live.said.isEmpty && previews() == ["All green."])
    model.receive(liveFrame())
    #expect(model.lines.count { $0.id == "voice-2" } == 1)
    #expect(model.spoken.held.isEmpty && previews().isEmpty)
    #expect(model.spoken.warning == nil)
}

@MainActor
@Test func aPublishedRoomEndRetiresAFinalEvenIfItsWriteFailed() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil)
    let room = LiveRoom.Identity(room: "a", generation: 1)
    model.receive(.connected)
    try model.receive(voiceFrame(1, room, #""action":"start""#))
    model.receive(liveFrame())
    var finals = LiveRoom.Finals()
    let lines = try finals.note(window(["t1 assistant final:Okay"]), room: room)
    model.hold(lines)
    model.receive(.disconnected)
    model.receive(.connected)
    try model.receive(voiceFrame(2, room, #""action":"end""#))
    #expect(model.spoken.held == lines)
    #expect(model.spoken.warning == nil)
    model.receive(liveFrame())
    #expect(model.spoken.held.isEmpty)
    let key = try #require(lines.first?.key)
    #expect(!model.transcript.records(key, through: model.spoken.shownThrough))
    #expect(model.spoken.warning == .missing)
    model.hold(lines)
    #expect(model.spoken.held.isEmpty)
    #expect(model.spoken.warning == .missing)
    try model.receive(voiceFrame(
        3,
        room,
        #""action":"utterance","role":"assistant","text":"Okay","utterance_id":"t1""#
    ))
    #expect(model.spoken.warning == nil)
}

@MainActor
@Test func aMissingUserCaptionAlsoWarnsWithoutBecomingAReply() async throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil)
    let room = LiveRoom.Identity(room: "r", generation: 1)
    model.receive(.connected)
    try model.receive(voiceFrame(1, room, #""action":"start""#))
    model.receive(liveFrame())
    let link = FakeLink()
    let live = LiveVoice { _, session, _ in
        CodexRoom(link: link, session: session, sound: FakeSound(), every: .milliseconds(20)) { true }
    }
    defer { live.end() }
    try link.captions(window(["t1 user final:Hello"]))
    live.start(room: client, session: "s", hold: model.hold, report: { Issue.record("\($0)") })
    await until("the user caption is held") { model.spoken.held.first?.mine == true }
    live.end()
    let said = LiveVoice.speaking(tail: model.spoken, said: live.said, named: model.settledCaption)
    #expect(said.map(\.text) == ["Hello"])
    #expect(LiveVoice.arriving(live.said, tail: model.spoken, named: model.settledCaption).isEmpty)
    try model.receive(voiceFrame(2, room, #""action":"end""#))
    #expect(model.spoken.held.isEmpty && model.spoken.warning == .missing)
    model.dismissCaptionWarning()
    #expect(model.spoken.warning == nil)
}

/// An ended room's held caption is dropped when the journal starts over.
@MainActor
@Test func aStartOverDropsTheOldLifesCaptions() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil)
    let old = LiveRoom.Identity(room: "a", generation: 1)
    let new = LiveRoom.Identity(room: "a", generation: 2)
    model.receive(.connected)
    try model.receive(voiceFrame(1, old, #""action":"start""#))
    model.receive(liveFrame())
    var finals = LiveRoom.Finals()
    try model.hold(finals.note(window(["t2 assistant final:All green."]), room: old))
    #expect(model.spoken.held.count == 1)
    model.receive(.reset)
    model.receive(.connected)
    try model.receive(voiceFrame(1, new, #""action":"start""#))
    model.receive(liveFrame())
    #expect(model.spoken.held.isEmpty)
    #expect(!model.lines.contains { $0.id == "voice-2" })
}

@MainActor
@Test(arguments: [false, true])
func aDelayedRoomCannotRetireAnotherRoomsIdenticalLine(sameRoom: Bool) throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil)
    let old = LiveRoom.Identity(room: "a", generation: 1)
    let new = LiveRoom.Identity(room: sameRoom ? "a" : "b", generation: sameRoom ? 2 : 1)
    let answered = #""action":"utterance","role":"assistant","text":"Okay","utterance_id":"t1""#
    let poll = try window(["t1 assistant final:Okay"])
    var finals = LiveRoom.Finals()
    model.hold(finals.note(poll, room: new))
    var said = LiveVoice.turn(poll)
    said.identity = new
    func previews() -> [String] {
        LiveVoice.arriving(said, tail: model.spoken, named: model.settledCaption).map(\.text)
    }
    #expect(previews() == ["Okay"])

    model.receive(.connected)
    try model.receive(voiceFrame(1, old, #""action":"start""#))
    try model.receive(voiceFrame(2, old, answered))
    try model.receive(voiceFrame(3, old, #""action":"end""#))
    try model.receive(voiceFrame(4, new, #""action":"start""#))
    model.receive(liveFrame())
    #expect(model.lines.contains { $0.id == "voice-2" })
    #expect(previews() == ["Okay"])

    model.receive(.disconnected)
    model.receive(.connected)
    try model.receive(voiceFrame(5, new, answered))
    let key = LiveRoom.LineKey(room: new, id: "t1")
    #expect(model.transcript.records(key, through: model.transcript.latestNamedVoice))
    #expect(!model.settledCaption(key))
    #expect(!model.lines.contains { $0.id == "voice-5" })
    #expect(previews() == ["Okay"])
    model.receive(liveFrame())
    #expect(model.lines.contains { $0.id == "voice-5" })
    #expect(model.settledCaption(key))
    #expect(previews().isEmpty)
}

@Test func theRoomSaysOnlyWhatTheRoomDoes() {
    // the session may work while the room listens:
    // the word is the room's, whatever the session does, and the feed
    // says the rest.
    #expect(VoiceRoom.status(.listening, muted: false, quiet: true) == "Say something")
    #expect(VoiceRoom.status(.listening, muted: false, quiet: false) == "Listening")
    #expect(VoiceRoom.status(.speaking, muted: false, quiet: false) == "Speaking")
    #expect(VoiceRoom.status(.speaking, muted: true, quiet: false) == "Muted")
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
    #expect(GoalBar.standing(working, step: "Run the tests") == "Working · Run the tests")
    // once it reached one, the latest milestone says most.
    var reached = working
    (reached.milestones, reached.milestone) = (3, "Triaged 12 issues")
    #expect(GoalBar.standing(reached, step: "Run the tests") == "3 milestones · Triaged 12 issues")
    #expect(GoalSheet.reached(1) == "1 milestone")
}

/// The menu's folder may wrap after each separator, and its text is
/// otherwise the path.
@Test func aFolderPathBreaksAtItsSeparators() {
    let path = "/home/cirocosta/.local/state/ev"
    let shown = SessionDetails.path(path)
    #expect(shown == "/\u{200B}home/\u{200B}cirocosta/\u{200B}.local/\u{200B}state/\u{200B}ev")
    #expect(shown.replacingOccurrences(of: "\u{200B}", with: "") == path)
}

/// A goal that is done keeps one line above the composer, not the two
/// and the room of one at work; its reason waits in the goal it opens.
@Test func aDoneGoalTakesOneLine() {
    var goal = Goal(plan: "x")
    #expect(GoalBar.lines(goal, title: "Fix it", standing: "Working toward it") == ("Fix it", "Working toward it"))
    (goal.status, goal.reason) = (.done, "Reproduced and fixed, with a long account of how")
    let standing = GoalBar.standing(goal)
    #expect(GoalBar.lines(goal, title: "Fix it", standing: standing) == ("Done · Fix it", nil))
    goal.status = .blocked
    #expect(GoalBar.lines(goal, title: "Fix it", standing: "Blocked · why").1 == "Blocked · why")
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
    let voice = LiveVoice.Turn(voice: "Okay", settled: false)
    #expect(LiveVoice.arriving(voice, tail: LiveRoom.Tail()) { _ in false }.isEmpty)
}
