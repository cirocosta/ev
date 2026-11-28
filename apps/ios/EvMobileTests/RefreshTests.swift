@testable import ev
import EvKit
import Foundation
import SwiftUI
import Testing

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

@MainActor
@Test func planFeedbackUsesOnlyTheSessionsOwnerCapability() async throws {
    let new = try Endpoint(baseURL: #require(URL(string: "http://new.test:7448")), token: "first")
    let old = try Endpoint(baseURL: #require(URL(string: "http://old.test:7448")), token: "second")
    let lists = Lists()
    let model = SessionsModel(clients: [new, old].map { EvClient(endpoint: $0) }, fetch: lists.fetch)
    let refresh = Task { await model.refresh() }
    await lists.settle(requests: 2)
    let newRequest = try #require(lists.requests.firstIndex(of: new.baseURL))
    let oldRequest = try #require(lists.requests.firstIndex(of: old.baseURL))
    let decoder = JSONDecoder()
    let legacy = try decoder.decode(ServerInfo.self, from: Data(
        #"{"api":9,"build":"old","name":"old","capabilities":[]}"#.utf8
    ))
    let capable = try decoder.decode(ServerInfo.self, from: Data(
        #"{"api":9,"build":"new","name":"new","capabilities":["plan-feedback-v1"]}"#.utf8
    ))
    lists.answer(oldRequest, with: .init(sessions: [], info: legacy))
    #expect(model.planFeedback(on: new) == nil)
    #expect(model.planFeedback(on: old) != true)
    lists.answer(newRequest, with: .init(sessions: [], info: capable))
    await refresh.value
    #expect(model.planFeedback(on: new) == true)
    #expect(model.planFeedback(on: old) == false)
    #expect(model.planFeedback(on: Endpoint(baseURL: new.baseURL, token: "changed")) == false)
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

/// A long block of code shows its first lines, and one line as long as
/// a page shows its start: neither is whole in the feed.
@Test
func aLongBlockOfCodeStartsFolded() {
    let short = (1 ... 30).map { "line \($0)" }.joined(separator: "\n")
    #expect(CodeBlock.head(of: short) == nil)
    let long = (1 ... 200).map { "line \($0)" }.joined(separator: "\n")
    let head = CodeBlock.head(of: long)
    #expect(head?.split(separator: "\n").count == 30)
    #expect(head?.hasSuffix("line 30") == true)
    let line = String(repeating: "x", count: 64 << 10)
    #expect(CodeBlock.head(of: line)?.utf8.count == CodeBlock.inlineBytes + 3)
    #expect(MonoBox.tail(of: line)?.utf8.count == MonoBox.inlineBytes + 3)
    #expect(MonoBox.tail(of: short) == (23 ... 30).map { "line \($0)" }.joined(separator: "\n"))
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

/// Only the end of the reader's own drag releases the hold (#1774): not
/// the scroll to the end after a send, and not a drag still under way.
@Test
func onlyTheEndOfADragReleasesTheHold() {
    #expect(HeldPlace.releases(from: .interacting, to: .idle))
    #expect(HeldPlace.releases(from: .decelerating, to: .idle))
    #expect(!HeldPlace.releases(from: .animating, to: .idle))
    #expect(!HeldPlace.releases(from: .idle, to: .interacting))
    #expect(!HeldPlace.releases(from: .interacting, to: .decelerating))
}

/// A drag that began on A's hold, with B sent before it settles, leaves
/// B's hold; an ordinary drag, as one putting the keyboard away, releases
/// the hold it began on; a resend of the same message is a new hold.
@Test
func aDragReleasesOnlyTheHoldItBeganOn() {
    let a = HeldPlace.Ticket(id: "a", generation: 1)
    let b = HeldPlace.Ticket(id: "b", generation: 2)
    var grabbed = HeldPlace.grabbed(a, from: .idle, to: .interacting, was: nil)
    #expect(grabbed == a)
    grabbed = HeldPlace.grabbed(b, from: .interacting, to: .decelerating, was: grabbed)
    #expect(!HeldPlace.releases(b, grabbed: grabbed, from: .decelerating, to: .idle), "A's drag released B")

    grabbed = HeldPlace.grabbed(a, from: .idle, to: .interacting, was: nil)
    #expect(HeldPlace.releases(a, grabbed: grabbed, from: .interacting, to: .idle))

    let resent = HeldPlace.Ticket(id: "a", generation: 3)
    #expect(!HeldPlace.releases(resent, grabbed: a, from: .interacting, to: .idle), "a resend lost its hold")
    #expect(!HeldPlace.releases(nil, grabbed: a, from: .interacting, to: .idle))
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
    #expect(model.error?.summary.contains("b.test") == true)
    // a plain sentence that says what to do, with the raw code kept aside (#1679).
    #expect(model.error?.summary.contains("Can't reach the server.") == true)
    #expect(model.error?.summary.contains("NSURLErrorDomain") == false)
    #expect(model.error?.detail?.contains("NSURLErrorDomain -1004") == true)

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
    let kept = PhraseFile.Entry(text: "Read the first files", prompt: run("a").fingerprint)
    try #require(PhraseFile.data(["a": kept])).write(to: file)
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

/// An archive that fails says so as what it is, and a refresh that then
/// succeeds does not take the message away; the machines' own trouble is
/// a separate message that the refresh does rewrite.
@MainActor
@Test
func aFailedActionOutlivesTheNextRefresh() async throws {
    // nothing listens here: the archive itself fails at once.
    let a = try #require(URL(string: "http://127.0.0.1:9"))
    let lists = Lists()
    let model = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: a, token: ""))], fetch: lists.fetch)
    let first = Task { await model.refresh() }
    await lists.settle(requests: 1)
    try lists.answer(0, title: "kept", tag: "v1")
    await first.value
    let session = try #require(model.sessions.first)

    let archive = Task { await model.archive(session, stoppingTurn: false, turn: nil) }
    await lists.settle(requests: 2)
    // the row stays until an archive succeeds, so the list is asked as it
    // was: nothing went missing that "unchanged since v1" would not bring.
    #expect(lists.tags == [nil, "v1"])
    #expect(model.sessions.map(\.displayTitle) == ["kept"], "the row never left")
    try lists.answer(1, title: "kept")
    await archive.value
    #expect(model.failure?.summary.hasPrefix("Could not archive the session") == true)
    #expect(model.error == nil)
    // the session is back: the archive did not happen.
    #expect(model.sessions.map(\.displayTitle) == ["kept"])

    let again = Task { await model.refresh() }
    await lists.settle(requests: 3)
    try lists.answer(2, title: "kept")
    await again.value
    #expect(model.failure != nil)
}

/// A table of an answer is rows of the feed, a few of its rows each, the
/// header shown once; a small one is one row. Short cells make a grid,
/// long ones records.
@Test
func aLongTableIsSeveralLines() throws {
    let rows = (1 ... 8).map { "| \($0) | finding \($0) with a sentence of evidence that is long | change |" }
    let text = "Findings:\\n\\n| # | Evidence | Change |\\n|---|---|---|\\n" + rows.joined(separator: "\\n")
    let line = #"{"seq":1,"type":"message","message":{"role":"assistant","text":"\#(text)"}}"#
    var transcript = Transcript()
    try transcript.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
    let feed = FeedLine.lines(of: transcript.blocks)
    var seen: [String] = []
    var firsts: [Bool] = []
    for case let .prose(.table(header, part, first, plan)) in feed.map(\.content) {
        #expect(header == ["#", "Evidence", "Change"])
        #expect(part.count <= FeedLine.tableRows)
        // the whole table's plan, whatever the part holds: its long cells
        // make it records.
        #expect(!plan.isGrid && plan.weights.isEmpty)
        seen += part.map { $0[0] }
        firsts.append(first)
    }
    #expect(seen == (1 ... 8).map(String.init))
    #expect(firsts == [true, false, false])
    #expect(Set(feed.map(\.id)).count == feed.count)
}
