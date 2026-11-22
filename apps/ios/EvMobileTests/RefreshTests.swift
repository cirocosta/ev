@testable import ev
import EvKit
import Foundation
import Testing

/// Stands in for each server's list route: records every request and
/// holds its response until the test answers or fails it.
@MainActor
final class Lists {
    private(set) var requests: [URL] = []
    private var waiting: [Int: CheckedContinuation<SessionsModel.Fetched, Error>] = [:]

    func fetch(_ client: EvClient, info _: Bool, known _: [String: String]?) async throws -> SessionsModel.Fetched {
        let n = requests.count
        requests.append(client.endpoint.baseURL)
        return try await withCheckedThrowingContinuation { waiting[n] = $0 }
    }

    /// Answers request `n` with one session titled `title`.
    func answer(_ n: Int, title: String) throws {
        let line = #"{"id":"42","title":"\#(title)","status":"idle","updated":"2026-11-21T20:00:00Z"}"#
        let s = try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
        waiting.removeValue(forKey: n)?.resume(returning: SessionsModel.Fetched(sessions: [s], projects: [:]))
    }

    /// Answers request `n` with no session at all.
    func answerEmpty(_ n: Int) {
        waiting.removeValue(forKey: n)?.resume(returning: SessionsModel.Fetched(sessions: [], projects: [:]))
    }

    func fail(_ n: Int) {
        waiting.removeValue(forKey: n)?.resume(throwing: URLError(.cannotConnectToHost))
    }

    /// Lets the model's refresh tasks run until `count` requests arrived.
    func settle(requests count: Int) async {
        while requests.count < count {
            await Task.yield()
        }
    }
}

/// Each machine shows its own newest answer: A updates while B is
/// offline, and an older answer from A arriving late does not undo it.
@MainActor
@Test
func eachMachineKeepsItsNewestRefresh() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    let first = Task { await model.refresh() }
    await lists.settle(requests: 2)
    let second = Task { await model.refresh() }
    await lists.settle(requests: 4)
    let (a1, b1, a2, b2) = try (
        #require(lists.requests.firstIndex(of: a)),
        #require(lists.requests.firstIndex(of: b)),
        #require(lists.requests.lastIndex(of: a)),
        #require(lists.requests.lastIndex(of: b))
    )

    // b has not answered either request, and a's newer answer shows.
    try lists.answer(a2, title: "new")
    for _ in 0 ..< 1000 where model.sessions.isEmpty {
        await Task.yield()
    }
    #expect(model.sessions.map(\.displayTitle) == ["new"])
    #expect(model.sessions.first?.ref == SessionRef(server: a, id: "42"))

    // a's first request answers last, with what it saw before.
    try lists.answer(a1, title: "old")
    lists.fail(b1)
    lists.fail(b2)
    await first.value
    await second.value
    #expect(model.sessions.map(\.displayTitle) == ["new"])
    #expect(model.machines.first { $0.id == b }?.error != nil)
    #expect(model.machines.first { $0.id == a }?.error == nil)
}

/// A session opened while a poll was in flight: its answer is dropped,
/// not published under the session, and the lists catch up once when the
/// session leaves; the dropped request cannot undo that later.
@MainActor
@Test
func anAnswerUnderAnOpenSessionIsDropped() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let lists = Lists()
    let model = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: a, token: ""))], fetch: lists.fetch)
    let held = Task { await model.refresh() }
    await lists.settle(requests: 1)

    model.sessionOpened()
    try lists.answer(0, title: "under the session")
    await held.value
    #expect(model.sessions.isEmpty)

    model.sessionClosed()
    await lists.settle(requests: 2)
    try lists.answer(1, title: "fresh")
    for _ in 0 ..< 1000 where model.sessions.isEmpty {
        await Task.yield()
    }
    #expect(model.sessions.map(\.displayTitle) == ["fresh"])
}

/// A lazy stack places rows it has not built by guessing, and guesses well
/// only when each element is one row: an answer is as many lines as it has
/// blocks, each with an id of its own, and everything else is one line.
@Test
func anAnswerIsOneLineForEachBlock() throws {
    let lines = [
        ##"{"seq":2,"type":"message","message":{"role":"assistant","text":"# Title\n\nOne.\n\n- a\n- b\n\nTwo."}}"##,
        #"{"seq":3,"type":"message","message":{"role":"assistant","text":"Short."}}"#,
    ]
    var transcript = Transcript()
    for line in lines {
        try transcript.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
    }
    let feed = FeedLine.lines(of: transcript.blocks)
    let prose = feed.filter {
        if case .prose = $0.content {
            true
        } else {
            false
        }
    }
    #expect(feed.count == 5, "four blocks, then one block")
    #expect(prose.count == 5)
    #expect(Set(feed.map(\.id)).count == feed.count)
    // nothing above the first line; blocks a block apart, also across
    // two answers that follow each other.
    #expect(feed.map(\.gap) == [0, Space.block, Space.block, Space.block, Space.block])
}

/// No row of the feed may be screens tall: a long list is several lines,
/// each of a few items, with every item kept once and in order.
@Test
func aLongListIsSeveralLines() throws {
    let items = (1 ... 20).map { "\($0). item \($0)" }.joined(separator: "\\n")
    let line = #"{"seq":1,"type":"message","message":{"role":"assistant","text":"Steps:\n\n\#(items)"}}"#
    var transcript = Transcript()
    try transcript.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
    let feed = FeedLine.lines(of: transcript.blocks)
    var markers: [String] = []
    for line in feed {
        if case let .prose(.list(part)) = line.content {
            #expect(part.count <= FeedLine.listItems)
            markers += part.map(\.marker)
        }
    }
    #expect(markers == (1 ... 20).map { "\($0)." })
    // the paragraph, then three parts: the first a block's distance from
    // the paragraph, the others an item's distance from the part before.
    #expect(feed.map(\.gap) == [0, Space.block, Space.item, Space.item])
    #expect(Set(feed.map(\.id)).count == feed.count)
}

/// A long block of code shows its first lines and says how many it has.
@Test
func aLongBlockOfCodeStartsFolded() {
    let short = (1 ... 30).map { "line \($0)" }.joined(separator: "\n")
    #expect(CodeBlock.head(of: short) == nil)
    let long = (1 ... 200).map { "line \($0)" }.joined(separator: "\n")
    let head = CodeBlock.head(of: long)
    #expect(head?.count == 200)
    #expect(head?.text.split(separator: "\n").count == 30)
    #expect(head?.text.hasSuffix("line 30") == true)
}

/// A paragraph of a page or more is several lines, cut after it is styled:
/// the parts together show the same characters as the whole, each ends
/// with a sentence, and none is heavier than a row may be.
@Test
@MainActor
func aVeryLongParagraphIsSeveralLines() {
    let sentence = "The walk along the wall takes about as long as it takes to stop thinking about the shop."
    let text = Array(repeating: sentence, count: 40).joined(separator: " ")
    let parts = FeedLine.parts(ofParagraph: text)
    let shown = parts.map { String($0.characters) }
    #expect(parts.count > 1)
    #expect(shown.joined() == text)
    #expect(shown.dropLast().allSatisfy { $0.hasSuffix(". ") })
    #expect(parts.allSatisfy { ParagraphParts.weight(of: $0) <= FeedLine.paragraph })
    // a paragraph of ordinary length stays one.
    #expect(FeedLine.parts(ofParagraph: sentence).count == 1)
}

/// A link stays a link on both sides of a cut, whatever its address looks
/// like in the source: a page-long address, a title with a bracket in it.
/// The same for strong text and code. Nothing of the source's marks shows.
@Test
@MainActor
func aCutLeavesLinksAndStylesWhole() throws {
    let label = Array(repeating: "a long label that goes on.", count: 120).joined(separator: " ")
    let address = "https://example.test/" + String(repeating: "x", count: 4096)
    let source = "See [\(label)](\(address) \"note ) end\") and **\(label)** and `\(label)`."
    let parts = FeedLine.parts(ofParagraph: source)
    #expect(parts.count > 3)
    let url = try #require(URL(string: address))
    var linked = 0
    var strong = 0
    var code = 0
    for part in parts {
        #expect(!String(part.characters).contains("]("))
        #expect(!String(part.characters).contains("**"))
        for run in part.runs {
            if let link = run.link {
                #expect(link == url)
                linked += 1
            }
            strong += run.inlinePresentationIntent?.contains(.stronglyEmphasized) == true ? 1 : 0
            code += run.inlinePresentationIntent?.contains(.code) == true ? 1 : 0
        }
    }
    // each style runs through more than one part.
    #expect(linked > 1 && strong > 1 && code > 1)
}

/// Text that offers no good place to end a part is cut all the same, since
/// a cut harms nothing once the text is styled: no sentence ends, no
/// spaces at all, hundreds of short lines.
@Test(arguments: [
    Array(repeating: "word", count: 4096).joined(separator: " "),
    String(repeating: "x", count: 20000),
    Array(repeating: "line", count: 500).joined(separator: "\n"),
])
@MainActor
func textWithNoPlaceToEndIsStillCut(text: String) {
    let parts = FeedLine.parts(ofParagraph: text)
    #expect(parts.count > 1)
    #expect(parts.map { String($0.characters) }.joined() == text)
    #expect(parts.allSatisfy { ParagraphParts.weight(of: $0) <= FeedLine.paragraph * 2 + FeedLine.paragraph / 8 })
}

/// A message of many lines or many characters starts folded, whether it
/// is on its way or already in the journal; a short one does not.
@Test
func aLongMessageStartsFolded() {
    #expect(!MessageBubble.isLong("Fix the test."))
    #expect(MessageBubble.isLong(Array(repeating: "line", count: 40).joined(separator: "\n")))
    #expect(MessageBubble.isLong(String(repeating: "word ", count: 200)))
}

/// The feed's rhythm: text of one answer sits close, an aside about tools
/// as close, and a message or the end of a turn opens a new passage, on
/// whichever side of it the other row is.
@Test
func theSpaceBetweenRowsFollowsTheirKinds() {
    #expect(Space.between(nil, .message) == 0)
    #expect(Space.between(.prose, .prose) == Space.block)
    #expect(Space.between(.aside, .prose) == Space.card)
    #expect(Space.between(.prose, .card) == Space.card)
    #expect(Space.between(.message, .aside) == Space.passage)
    #expect(Space.between(.prose, .turnEnd) == Space.passage)
    #expect(Space.between(.turnEnd, .message) == Space.passage)
    #expect(Space.item < Space.block && Space.block < Space.card && Space.card < Space.passage)
}

/// A paragraph of many one-letter lines is few bytes and a tall row all the
/// same: through the feed's own path it comes out as several lines, where
/// one line of the same bytes stays one.
@Test
@MainActor
func aParagraphOfManyShortLinesIsCutByItsHeight() throws {
    let feed = { (text: String) throws -> [FeedLine] in
        let body = try JSONSerialization.data(withJSONObject: [
            "seq": 1, "type": "message", "message": ["role": "assistant", "text": text],
        ])
        var transcript = Transcript()
        try transcript.apply(JSONDecoder().decode(Event.self, from: body))
        return FeedLine.lines(of: transcript.blocks)
    }
    let tall = Array(repeating: "x", count: 128).joined(separator: "\n")
    #expect(tall.utf8.count == 255)
    #expect(try feed(tall).count > 1)
    #expect(try feed(String(repeating: "x", count: 255)).count == 1)
}

/// The room under a held message comes only from that message's own place:
/// after a second send, the first message's place, still the only one
/// measured, gives none, until the second reports.
@Test
func aPlaceMeasuredForOneMessageNeverServesAnother() {
    let stale = (id: "a", y: CGFloat(1200))
    #expect(HeldPlace.floor(target: "a", measured: stale, visible: 670, peek: 40) == 1830)
    #expect(HeldPlace.floor(target: "b", measured: stale, visible: 670, peek: 40) == 0)
    #expect(HeldPlace.floor(target: "b", measured: (id: "b", y: 1900), visible: 670, peek: 40) == 2530)
    // no target, as after a send that failed; no measure yet; no feed.
    #expect(HeldPlace.floor(target: nil, measured: stale, visible: 670, peek: 40) == 0)
    #expect(HeldPlace.floor(target: "a", measured: nil, visible: 670, peek: 40) == 0)
    #expect(HeldPlace.floor(target: "a", measured: stale, visible: 0, peek: 40) == 0)
}

/// An engine that answers when told, and records what it was asked.
private actor Scripted: PhraseEngine {
    nonisolated let ready = true
    private(set) var asked: [String] = []
    private var gates: [String: CheckedContinuation<String?, Never>] = [:]

    func phrase(for digest: ToolDigest) async -> String? {
        asked.append(digest.key)
        return await withCheckedContinuation { gates[digest.key] = $0 }
    }

    func answer(_ key: String, _ text: String?) {
        gates.removeValue(forKey: key)?.resume(returning: text)
    }
}

private func run(_ name: String) -> ToolDigest {
    ToolDigest(key: name, lines: ["Read first.swift", "Read last.swift", "Read files.swift"])
}

/// Runs are put into words one at a time, the last asked first; a phrase
/// is kept, and a run the model had nothing for is not asked again.
@Test @MainActor
func runsArePutIntoWordsOneAtATime() async {
    let engine = Scripted()
    let phrases = ToolSummaries(engine: engine)
    let (a, b, c) = (run("a"), run("b"), run("c"))
    async let first = phrases.phrase(for: a)
    while await engine.asked.isEmpty {
        await Task.yield()
    }
    async let second = phrases.phrase(for: b)
    async let third = phrases.phrase(for: c)
    for _ in 0 ..< 50 {
        await Task.yield()
    }
    #expect(await engine.asked == [a.key])

    await engine.answer(a.key, "read the first three files.")
    #expect(await first == "Read the first three files")
    while await engine.asked.count < 2 {
        await Task.yield()
    }
    let next = await engine.asked[1]
    await engine.answer(next, "Sorry, I can't help with that")
    while await engine.asked.count < 3 {
        await Task.yield()
    }
    let last = await engine.asked[2]
    await engine.answer(last, "Looked over the last files")
    let both = await [second, third]
    #expect(both.compactMap(\.self) == ["Looked over the last files"])

    #expect(phrases.phrase(of: a.key) == "Read the first three files")
    #expect(!phrases.mayAsk(a.key))
    #expect(!phrases.mayAsk(next))
    #expect(await engine.asked.count == 3)
}

/// What the device's own model says of three real runs, printed for a
/// person to judge. Asked for by name: a simulator says its model is
/// available and then has none to run.
@Test(.enabled(if: ProcessInfo.processInfo.environment["EV_PHRASES_EVAL"] != nil))
func theDeviceModelPutsRunsIntoWords() async {
    let runs = [
        [
            "Ran git status --short", "Ran git diff main...HEAD --stat", "Read SessionDetail/FeedRows.swift",
            "Read SessionDetail/FeedLines.swift", "Searched ToolSummary", "Read EvKit/ToolPresentation.swift",
        ],
        [
            "Edited src/pair.rs", "Edited src/main.rs", "Ran cargo fmt", "Ran cargo test -p ev-cli pair (exit 101)",
            "Edited src/pair.rs", "Ran cargo test -p ev-cli pair", "Ran cargo clippy -p ev-cli -- -D warnings",
        ],
        [
            "Ran gh pr view 1267 --json title,body,files", "Ran gh pr diff 1267",
            "Read SessionDetail/SessionView.swift", "Searched anchorAt", "Ran gh pr checks 1267",
        ],
    ]
    let engine = OnDevice()
    for (i, lines) in runs.enumerated() {
        let start = ContinuousClock.now
        let raw = await engine.phrase(for: ToolDigest(key: "run\(i)", lines: lines))
        let took = ContinuousClock.now - start
        print("PHRASE \(i) took \(took) raw=\(raw ?? "nil") kept=\(raw.flatMap(ToolDigest.clean) ?? "nil")")
        #expect(raw != nil)
    }
}

/// A message queued while a turn still ran sits after the turn's last
/// line. The turn's end belongs to that line, and the message keeps the
/// time it was sent (#1274).
@Test
func aTurnsEndStaysOnItsOwnLine() throws {
    func line(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    var t = Transcript()
    try t.apply(line(#"{"seq":1,"time":"2026-10-18T18:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#))
    try t.apply(line(
        #"{"seq":2,"time":"2026-10-18T18:00:05Z","type":"message","message":{"role":"assistant","text":"Did A."}}"#
    ))
    try t.apply(line(
        #"{"seq":3,"time":"2026-10-18T18:07:00Z","type":"input","input":{"id":"i1","text":"then B","mode":"queue"}}"#
    ))
    let sent = try #require(FeedLine.lines(of: t.blocks).last?.stamp)
    try t
        .apply(
            line(#"{"seq":4,"time":"2026-10-18T18:30:00Z","type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#)
        )
    let lines = FeedLine.lines(of: t.blocks)
    let answer = try #require(lines.first { $0.isOutput })
    let message = try #require(lines.last { $0.isMessage })
    #expect(answer.endsTurn == "t1")
    #expect(answer.stamp != nil)
    #expect(message.endsTurn == nil)
    #expect(message.stamp == sent)

    // a turn that left no line of its own keeps a line for its end,
    // rather than marking the turn before it.
    try t.apply(line(#"{"seq":5,"time":"2026-10-18T18:30:01Z","type":"turn.start","turn_start":{"id":"t2"}}"#))
    try t
        .apply(
            line(#"{"seq":6,"time":"2026-10-18T18:31:00Z","type":"turn.end","turn_end":{"id":"t2","status":"done"}}"#)
        )
    let after = FeedLine.lines(of: t.blocks)
    #expect(after.first { $0.isOutput }?.endsTurn == "t1")
    #expect(after.count == lines.count + 1)
}

/// One machine with no sessions and one that fails is not an outage: a
/// session can start on the one that answered. Until every machine has
/// answered or failed, the page waits rather than guess (#1271).
@MainActor
@Test
func oneMachineThatAnswersIsNotAnOutage() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    let refresh = Task { await model.refresh() }
    await lists.settle(requests: 2)
    let (toA, toB) = try (#require(lists.requests.firstIndex(of: a)), #require(lists.requests.firstIndex(of: b)))

    lists.fail(toB)
    for _ in 0 ..< 1000 where !model.loaded {
        await Task.yield()
    }
    // b failed and a has not said anything yet.
    #expect(model.reach == .waiting)

    lists.answerEmpty(toA)
    await refresh.value
    #expect(model.sessions.isEmpty)
    #expect(model.reach == .some)
    #expect(model.error?.contains("b.test") == true)

    // both fail: now it is an outage.
    let again = Task { await model.refresh() }
    await lists.settle(requests: 4)
    lists.fail(2)
    lists.fail(3)
    await again.value
    #expect(model.reach == .none)
}

/// The phrases kept on disk are read off the main actor, and the model is
/// asked nothing until they are in: a run whose phrase is on disk gets it
/// from there, and a run without one can still be put into words (#1297).
@Test @MainActor
func keptPhrasesAreReadBeforeTheModelIsAsked() async throws {
    let file = FileManager.default.temporaryDirectory.appending(path: "phrases-\(UUID().uuidString).json")
    defer { try? FileManager.default.removeItem(at: file) }
    try JSONEncoder().encode(["a": "Read the first files"]).write(to: file)
    let engine = Scripted()
    let phrases = ToolSummaries(engine: engine, file: file)
    // asked at once, before the file can have been read.
    #expect(await phrases.phrase(for: run("a")) == "Read the first files")
    #expect(await engine.asked.isEmpty)

    async let made = phrases.phrase(for: run("b"))
    while await engine.asked.isEmpty {
        await Task.yield()
    }
    await engine.answer("b", "Read last.swift again")
    #expect(await made == "Read last.swift again")
    #expect(await engine.asked == ["b"])
}

/// A poll that brings what was there does not put the fleet's list in
/// order again, and neither does one that fails; a changed answer does.
/// Each still settles its request, so an older answer cannot come back
/// (#1292).
@MainActor
@Test
func anUnchangedPollDoesNotArrangeTheFleet() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let lists = Lists()
    let model = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: a, token: ""))], fetch: lists.fetch)
    func poll(_ n: Int, _ answer: (Int) throws -> Void) async throws {
        let refresh = Task { await model.refresh() }
        await lists.settle(requests: n + 1)
        try answer(n)
        await refresh.value
    }
    try await poll(0) { try lists.answer($0, title: "same") }
    #expect(model.arranges == 1)
    for n in 1 ... 8 {
        try await poll(n) { try lists.answer($0, title: "same") }
    }
    #expect(model.arranges == 1)
    try await poll(9) { lists.fail($0) }
    #expect(model.arranges == 1)
    #expect(model.error != nil)
    #expect(model.sessions.map(\.displayTitle) == ["same"])
    // a real change arranges, and clears the failure.
    try await poll(10) { try lists.answer($0, title: "new") }
    #expect(model.arranges == 2)
    #expect(model.sessions.map(\.displayTitle) == ["new"])
    #expect(model.error == nil)
}

/// A model that answers with words not worth keeping is still a model
/// that works: the run keeps its tally and the next one is asked. Only
/// a model that gives no answer, three times in a row, is left alone
/// (#1306).
@Test @MainActor
func aGenericAnswerDoesNotTurnTheModelOff() async {
    let engine = Scripted()
    let phrases = ToolSummaries(engine: engine)
    func ask(_ name: String, answer: String?) async -> String? {
        async let phrase = phrases.phrase(for: run(name))
        while await !engine.asked.contains(name) {
            await Task.yield()
        }
        await engine.answer(name, answer)
        return await phrase
    }
    for name in ["a", "b", "c", "d"] {
        #expect(await ask(name, answer: "Checked the code for errors") == nil)
    }
    #expect(phrases.mayAsk("e"))
    #expect(await ask("e", answer: "Read last.swift again") == "Read last.swift again")

    // no answer at all, three times: the model is not there.
    for name in ["f", "g", "h"] {
        #expect(await ask(name, answer: nil) == nil)
    }
    #expect(!phrases.mayAsk("i"))
    #expect(await phrases.phrase(for: run("i")) == nil)
    #expect(await engine.asked.count == 8)
}

/// What one projection of a long history costs, printed for #1294: the
/// rows of 5,000 and 20,000 records, each made again as a real append
/// would make them. Run by name; it measures, it asserts nothing.
@Test(.enabled(if: ProcessInfo.processInfo.environment["EV_ROWS_COST"] != nil), arguments: [5000, 20000])
func whatProjectingALongHistoryCosts(records: Int) throws {
    var t = Transcript()
    var seq = 0
    func apply(_ body: String) throws {
        seq += 1
        let time = String(format: "2026-11-22T%02d:%02d:%02dZ", seq / 3600 % 24, seq / 60 % 60, seq % 60)
        try t.apply(JSONDecoder().decode(Event.self, from: Data(#"{"seq":\#(seq),"time":"\#(time)",\#(body)}"#.utf8)))
    }
    // turns of a message, a few calls with results, and an answer.
    while seq < records {
        let n = seq
        try apply(#""type":"input","input":{"id":"i\#(n)","text":"Look at file \#(n)","mode":"queue"}"#)
        try apply(#""type":"turn.start","turn_start":{"id":"t\#(n)"}"#)
        for c in 0 ..< 3 {
            let call = #"{"id":"c\#(n)-\#(c)","name":"read_file","arguments":{"path":"/a/f\#(n)-\#(c).swift"}}"#
            try apply(#""type":"message","message":{"role":"assistant","text":"","tool_calls":[\#(call)]}"#)
            try apply(#""type":"message","message":{"role":"tool","tool_call_id":"c\#(n)-\#(c)","text":"ok"}"#)
        }
        let answer = "File \(n) holds **three** types and a `main`.\\n\\n- one\\n- two\\n\\nThat is all of it."
        try apply(#""type":"message","message":{"role":"assistant","text":"\#(answer)"}"#)
        try apply(#""type":"turn.end","turn_end":{"id":"t\#(n)","status":"done"}"#)
    }
    let clock = ContinuousClock()
    // the first pass parses every answer; the ones after find them kept.
    let cold = clock.measure { _ = FeedLine.lines(of: t.blocks) }
    var lines = 0
    let warm = clock.measure {
        for _ in 0 ..< 10 {
            lines = FeedLine.lines(of: t.blocks).count
        }
    }
    print("ROWS \(seq) records, \(lines) lines: cold \(cold), warm \(warm / 10) per projection")
}
