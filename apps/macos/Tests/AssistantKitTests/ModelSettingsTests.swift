@testable import AssistantKit
import EvKit
import Foundation
import Testing

@Test func `model settings follow the journal without rebuilding messages`() throws {
    let sample = SampleChapter()
    var journal = try sample.journal()
    let initial = #"{"model":"first","effort":"low"}"#
    let replay = sample.line([
        #"{"seq":1,"type":"session","session":{\#(sample.identity),"settings":\#(initial)}}"#,
        #"{"seq":2,"type":"input","input":{"id":"i","mode":"queue","text":"Hello"}}"#,
        #"{"seq":3,"type":"settings","settings":{"effort":"high"}}"#,
        sample.live,
    ].joined(separator: "\n"))
    let loaded = try journal.receive(lineage: sample.log, bytes: replay)
    let first = try #require(loaded)
    #expect(first.settings.choice == ModelChoice(provider: "", model: "first"))
    #expect(first.settings.effort == "high")
    let move = sample.line(#"{"seq":4,"type":"settings","settings":{"provider":"second","model":"new","effort":""}}"#)
    let changed = try journal.receive(lineage: sample.log, bytes: move)
    let next = try #require(changed)
    #expect(next.settings.choice == ModelChoice(provider: "second", model: "new"))
    #expect(next.settings.effort == "high")
    #expect(next.rows.count == 1)
    #expect(next.unchangedRows(from: first) == 1)
    #expect(journal.reconnect() == 4)
    let resume = sample.line([
        #"{"seq":5,"type":"settings","settings":{"model":"newer"}}"#,
        sample.live,
    ].joined(separator: "\n"))
    let resumed = try journal.receive(lineage: sample.log, bytes: resume)
    let latest = try #require(resumed)
    #expect(latest.settings.choice == ModelChoice(provider: "second", model: "newer"))
    #expect(latest.settings.effort == "high")
}

@Test func `offer only session providers with their own models and efforts`() async throws {
    let owner = SampleChapter().domain
    let catalog = """
    {"providers":[{"name":"private","models":["same"],"efforts":["low"]},
                  {"name":"codex","models":["same"],"efforts":["low"],"model_efforts":{"same":["high"]}}]}
    """
    let details = """
    {"providers":[{"id":"private","adapter":"claude","name":"Writing"},
                  {"id":"audio","adapter":"test","name":"Microphone"}]}
    """
    let script = ScriptedHTTP(on: owner, [.success(Data(catalog.utf8)), .success(Data(details.utf8))])
    let providers = try await Daemon(http: script).modelProviders(on: owner)
    #expect(providers.map(\.id) == ["private", "codex"])
    #expect(providers.first?.isClaude == true)
    #expect(providers.first?.title == "Writing")
    #expect(providers.first?.catalog.keeps("high", movingTo: "same") == false)
    #expect(providers.last?.catalog.keeps("high", movingTo: "same") == true)
    #expect(await script.calls == ["GET /v1/models", "GET /v1/providers/settings"])
}

@Test func `a model change binds the provider and chapter and writes only the requested fields`() async throws {
    let sample = SampleChapter()
    let target = try sample.view().target
    let response = Data(#"{"seq":4}"#.utf8)
    let script = ScriptedHTTP(on: sample.domain, [.success(response), .success(response)])
    let daemon = Daemon(http: script)
    let old = ModelSelection(choice: ModelChoice(provider: "codex", model: "one"), effort: "max")
    let new = ModelSelection(choice: ModelChoice(provider: "other", model: "one"), effort: "low")
    let effort = ModelSelection(choice: new.choice, effort: "high")
    let seq = try await daemon.configure(target, from: old, to: new)
    #expect(seq == 4)
    _ = try await daemon.configure(target, from: new, to: effort)
    let commands = try await script.bodies.map { try JSONDecoder().decode([String: String].self, from: $0) }
    #expect(commands == [
        [
            "type": "settings.change",
            "expected_incarnation": sample.life,
            "provider": "other",
            "model": "one",
            "effort": "low",
        ],
        ["type": "settings.change", "expected_incarnation": sample.life, "effort": "high"],
    ])
    let changed = ScriptedHTTP(on: SampleChapter().domain)
    await #expect(throws: DaemonError.self) {
        _ = try await Daemon(http: changed).configure(target, from: old, to: new)
    }
    #expect(await changed.calls.isEmpty)
    let empty = ScriptedHTTP(on: sample.domain)
    var incomplete = old
    incomplete.choice.provider = ""
    await #expect(throws: DaemonError.self) {
        _ = try await Daemon(http: empty).configure(target, from: old, to: incomplete)
    }
    #expect(await empty.calls.isEmpty)
}

/// Deliver settings events independently of the command response.
@MainActor private final class ModelHTTP: LocalTransport {
    let client = "test"
    let socket: String
    let sample = SampleChapter()
    private var stream: SocketHTTP.Consumer?
    var initial: String?
    private(set) var posts = 0
    var reply: Result<Data, DaemonError> = .success(Data(#"{"seq":3}"#.utf8))

    init(_ directory: URL) {
        socket = directory.appending(path: "unused.sock").path
    }

    func emit(_ row: String) throws {
        try stream?(sample.log, sample.line(row))
    }

    func update(_ seq: Int, model: String) throws {
        try emit(#"{"seq":\#(seq),"type":"settings","settings":{"provider":"codex","model":"\#(model)"}}"#)
    }

    func request(_ path: String, method: String, body: Data, consume: SocketHTTP.Consumer?) async throws -> Data {
        let s = sample
        if let consume {
            stream = consume
            try consume(s.log, s.line([initial ?? s.start, s.live].joined(separator: "\n")))
            try await Task.sleep(for: .seconds(20))
            throw DaemonError.unavailable("stream closed")
        }
        switch (method, path) {
        case ("GET", "/v1/info"):
            return try await ScriptedHTTP(on: s.domain).request(path, method: method, body: body, consume: nil)
        case ("GET", "/v1/sessions?top_level=true"):
            return Data(#"[{\#(s.identity),"status":"idle"}]"#.utf8)
        case ("GET", "/v1/assistants"):
            return profileCatalog()
        case ("POST", "/v1/sessions/\(s.id)/commands"):
            posts += 1
            return try reply.get()
        default:
            throw DaemonError.invalid("Unexpected request.")
        }
    }
}

@MainActor private func waitForModel(_ page: Page, through seq: UInt64) async throws {
    let limit = ContinuousClock.now + .seconds(3)
    while (page.view?.cursor ?? 0) < seq, page.failure == nil, ContinuousClock.now < limit {
        try await Task.sleep(for: .milliseconds(5))
    }
    try #require(page.view?.cursor == seq)
}

@Test @MainActor func `partial settings stay unknown and replay never writes a model`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let http = ModelHTTP(temp.directory)
    let book = Notebook(daemon: Daemon(http: http))
    await book.refresh()
    let page = try #require(book.page)
    let reading = Task { await page.read(from: book.daemon) }
    defer { reading.cancel() }
    try await waitForModel(page, through: 1)
    let initial = try #require(page.view?.settings)
    #expect(initial.choice == ModelChoice(provider: "", model: ""))
    #expect(initial.effort.isEmpty)
    try http.emit(#"{"seq":2,"type":"settings","settings":{"effort":"high"}}"#)
    try await waitForModel(page, through: 2)
    let partial = try #require(page.view?.settings)
    #expect(partial.choice == initial.choice)
    #expect(partial.effort == "high")
    #expect(page.modelError == nil)
    #expect(http.posts == 0)
    #expect(throws: StreamEnd.closed) { try http.emit(#"{"type":"close","seq":3}"#) }
    try await waitForModel(page, through: 3)
    let next = ModelSelection(choice: ModelChoice(provider: "codex", model: "one"), effort: "low")
    await page.changeModel(from: partial, to: next, in: book)
    #expect(!book.writable)
    #expect(page.view?.settings == partial)
    #expect(http.posts == 0)
}

@Test @MainActor func `the journal wins when a second choice overtakes a receipt`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let http = ModelHTTP(temp.directory)
    let book = Notebook(daemon: Daemon(http: http))
    await book.refresh()
    let page = try #require(book.page)
    let reading = Task { await page.read(from: book.daemon) }
    defer { reading.cancel() }
    try await waitForModel(page, through: 1)
    page.draft.text = "Still composing"
    let old = try #require(page.view?.settings)
    var next = old
    next.choice = ModelChoice(provider: "codex", model: "one")
    await page.changeModel(from: old, to: next, in: book)
    #expect(page.changingModel)
    #expect(page.view?.settings == old)
    await page.changeModel(from: old, to: next, in: book)
    try http.update(2, model: "one")
    try http.update(3, model: "two")
    try await waitForModel(page, through: 3)
    #expect(!page.changingModel)
    #expect(page.modelError != nil)
    #expect(page.view?.settings.choice.model == "two")
    await page.changeModel(from: old, to: next, in: book)
    #expect(http.posts == 1)
    #expect(page.draft.text == "Still composing")
}

@Test @MainActor func `a refusal or dropped settings reply cannot trigger a second write`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let http = ModelHTTP(temp.directory)
    let book = Notebook(daemon: Daemon(http: http))
    await book.refresh()
    let page = try #require(book.page)
    let reading = Task { await page.read(from: book.daemon) }
    defer { reading.cancel() }
    try await waitForModel(page, through: 1)
    let old = try #require(page.view?.settings)
    var next = old
    next.choice = ModelChoice(provider: "codex", model: "new")
    http.reply = .failure(.refused(status: 409, code: "not_controller", reason: nil, message: "In use"))
    await page.changeModel(from: old, to: next, in: book)
    #expect(page.modelError == .notice("In use"))
    #expect(page.view?.settings == old)
    page.dismissModelError()
    #expect(page.modelError == nil)
    #expect(page.displayedModel == old)
    #expect(http.posts == 1)
    http.reply = .failure(.unavailable("Lost reply"))
    await page.changeModel(from: old, to: next, in: book)
    #expect(page.modelError != nil)
    #expect(page.view?.settings == old)
    let warning = page.modelError
    page.dismissModelError()
    #expect(page.modelError == warning)
    try http.update(2, model: "new")
    try await waitForModel(page, through: 2)
    #expect(page.modelError == nil)
    #expect(page.view?.settings == next)
    #expect(page.displayedModel == next)
    #expect(http.posts == 2)
}

@Test @MainActor func `an offline picker retains uncertainty until a live replay`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let http = ModelHTTP(temp.directory)
    http.initial = """
    {"seq":1,"type":"session","session":{\(http.sample.identity),
    "settings":{"provider":"codex","model":"first","effort":"high"}}}
    """.replacingOccurrences(of: "\n", with: "")
    let book = Notebook(daemon: Daemon(http: http))
    await book.refresh()
    let page = try #require(book.page)
    let reading = Task { await page.read(from: book.daemon) }
    try await waitForModel(page, through: 1)
    let old = try #require(page.displayedModel)
    #expect(old.choice.model == "first")
    let next = ModelSelection(choice: ModelChoice(provider: "codex", model: "new"), effort: "low")
    http.reply = .failure(.unavailable("Lost reply"))
    await page.changeModel(from: old, to: next, in: book)
    let warning = try #require(page.modelError)
    #expect(warning == .unconfirmed)
    reading.cancel()
    await reading.value
    #expect(!book.writable)
    page.dismissModelError()
    #expect(page.modelError == warning)
    #expect(page.displayedModel == old)
    #expect(http.posts == 1)

    let resumed = Task { await page.read(from: book.daemon) }
    defer { resumed.cancel() }
    let limit = ContinuousClock.now + .seconds(3)
    while !page.connected, page.failure == nil, ContinuousClock.now < limit {
        try await Task.sleep(for: .milliseconds(5))
    }
    try #require(page.connected)
    #expect(page.modelError == nil)
    #expect(page.displayedModel == old)
    #expect(http.posts == 1)
}
