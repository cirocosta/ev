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

/// A paragraph of a page or more is several lines: nothing is lost, each
/// part ends with a sentence, and marks that style text stay in one part.
@Test
func aVeryLongParagraphIsSeveralLines() {
    let sentence = "The walk along the wall takes about as long as it takes to stop thinking about the shop."
    let text = Array(repeating: sentence, count: 40).joined(separator: " ")
    let parts = FeedLine.parts(ofParagraph: text)
    #expect(parts.count > 1)
    #expect(parts.joined() == text)
    #expect(parts.dropLast().allSatisfy { $0.hasSuffix(". ") })
    #expect(parts.allSatisfy { $0.count <= FeedLine.paragraph })

    // a part does not end inside code or strong text.
    let marked = Array(repeating: "Run `make test. Then` look. Keep **this. And this** whole.", count: 60)
        .joined(separator: " ")
    let pieces = FeedLine.parts(ofParagraph: marked)
    #expect(pieces.count > 1)
    #expect(pieces.joined() == marked)
    #expect(pieces.allSatisfy { $0.count(where: { $0 == "`" }).isMultiple(of: 2) })
    #expect(pieces.allSatisfy { $0.components(separatedBy: "**").count % 2 == 1 })
}

/// Text is never cut inside a mark or a word: a link whose address runs for
/// pages, a span of code that never closes and a word with no space each
/// stay in one part, which the feed shows folded. Text with spaces and no
/// sentence ends is still cut, at a space.
@Test
func aPartNeverEndsInsideAMarkOrAWord() {
    let address = "https://example.test/" + String(repeating: "x", count: 4096)
    let link = "See [artifact](\(address)) for the result."
    #expect(FeedLine.parts(ofParagraph: link) == [link])
    #expect(ProseRow.long(.paragraph(link)) == link)

    let open = "See `" + Array(repeating: "a long span of code that goes on", count: 300).joined(separator: " ")
    #expect(FeedLine.parts(ofParagraph: open) == [open])

    let word = String(repeating: "x", count: 20000)
    #expect(FeedLine.parts(ofParagraph: word) == [word])

    let words = Array(repeating: "word", count: 4096).joined(separator: " ")
    let parts = FeedLine.parts(ofParagraph: words)
    #expect(parts.count > 1)
    #expect(parts.joined() == words)
    #expect(parts.allSatisfy { $0.count <= FeedLine.paragraph + 8 })
    // a paragraph of ordinary length is not folded.
    #expect(ProseRow.long(.paragraph("Short.")) == nil)
}

/// A message of many lines or many characters starts folded, whether it
/// is on its way or already in the journal; a short one does not.
@Test
func aLongMessageStartsFolded() {
    #expect(!MessageBubble.isLong("Fix the test."))
    #expect(MessageBubble.isLong(Array(repeating: "line", count: 40).joined(separator: "\n")))
    #expect(MessageBubble.isLong(String(repeating: "word ", count: 200)))
}

/// The parts of a split paragraph read as the paragraph does: styled each
/// on its own and put together, they show the same words as the whole,
/// with no mark left over as written. A cut inside emphasis, strong text,
/// code or a link would leave its marks in both halves.
@Test
@MainActor
func aSplitParagraphReadsAsTheWhole() {
    let sentence = "Keep *this phrase. And this* whole, and **that. One too**, with `code. In it` "
        + "and [a link. With a stop](https://example.com/a.b) to follow."
    let text = Array(repeating: sentence, count: 40).joined(separator: " ")
    let parts = FeedLine.parts(ofParagraph: text)
    #expect(parts.count > 1)
    #expect(parts.joined() == text)
    let shown = { (source: String) in String(inlineMarkdown(source).characters) }
    #expect(parts.map(shown).joined() == shown(text))
    #expect(!parts.map(shown).joined().contains("*"))
    #expect(!parts.map(shown).joined().contains("]("))
}

/// The feed's rhythm: text of one answer sits close, an aside about tools
/// as close, and a message or the end of a turn opens a new passage, on
/// whichever side of it the other row is.
@Test
func theSpaceBetweenRowsFollowsTheirKinds() {
    #expect(Space.between(nil, .message) == 0)
    #expect(Space.between(.prose, .prose) == Space.block)
    #expect(Space.between(.aside, .prose) == Space.block)
    #expect(Space.between(.prose, .card) == Space.card)
    #expect(Space.between(.message, .aside) == Space.passage)
    #expect(Space.between(.prose, .turnEnd) == Space.passage)
    #expect(Space.between(.turnEnd, .message) == Space.passage)
    #expect(Space.item < Space.block && Space.block < Space.card && Space.card < Space.passage)
}
