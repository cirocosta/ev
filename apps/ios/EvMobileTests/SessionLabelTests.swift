@testable import ev
@_spi(Fixtures) import EvKit
import Foundation
import os
import Testing

private let release = SessionLabel(named: "release")
private let backend = SessionLabel(named: "backend")

private func entry(_ labels: [SessionLabel], revision: Int) throws -> Data {
    let encoded = try JSONEncoder().encode(labels)
    let list = try #require(String(validating: encoded, as: UTF8.self))
    return Data(
        #"{"id":"s","status":"idle","incarnation":"life","labels":\#(list),"label_revision":\#(revision)}"#.utf8
    )
}

private func session(_ labels: [SessionLabel], revision: Int) throws -> SessionInfo {
    try JSONDecoder().decode(SessionInfo.self, from: entry(labels, revision: revision))
}

/// A server of one session whose labels another client may change: it
/// takes an edit as the real one does, by its id, then its revision.
private final class LabelStub: URLProtocol, @unchecked Sendable {
    struct Server {
        var labels: [SessionLabel] = []
        var revision = 0
        var recorded: [String: [SessionLabel]] = [:]
        var asked: [String] = []
        /// Records the next edit and loses its answer.
        var losesNext = false
    }

    static let server = OSAllocatedUnfairLock(initialState: Server())

    static func client() -> EvClient {
        server.withLock { $0 = Server() }
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [LabelStub.self]
        return EvClient(
            fixtureEndpoint: Endpoint(baseURL: URL(string: "http://labels.invalid:7448")!, token: ""),
            configuration: config
        )
    }

    private struct Edit: Decodable {
        var request_id: String // swiftlint:disable:this identifier_name
        var expected_revision: Int // swiftlint:disable:this identifier_name
        var labels: [SessionLabel]
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url else { return }
        let body = request.httpMethod == "PUT" ? Self.body(of: request) : nil
        let answer = Self.server.withLock { server -> (Int, Data)? in
            guard let body, let edit = try? JSONDecoder().decode(Edit.self, from: body) else {
                return try? (200, entry(server.labels, revision: server.revision))
            }
            server.asked.append(edit.request_id)
            if server.recorded[edit.request_id] == nil {
                guard edit.expected_revision == server.revision else {
                    let refusal = #"{"code":"conflict","error":"session labels changed; reload before editing"}"#
                    return (409, Data(refusal.utf8))
                }
                server.revision += 1
                server.labels = edit.labels
                server.recorded[edit.request_id] = edit.labels
            }
            if server.losesNext {
                server.losesNext = false
                return nil
            }
            let encoded = try? JSONEncoder().encode(edit.labels)
            let list = encoded.flatMap { String(validating: $0, as: UTF8.self) } ?? "[]"
            let receipt = #"{"request_id":"\#(edit.request_id)","revision":\#(edit.expected_revision + 1),"#
                + #""labels":\#(list)}"#
            return (200, Data(receipt.utf8))
        }
        guard let (status, data) = answer,
              let reply = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)
        else {
            client?.urlProtocol(self, didFailWithError: URLError(.networkConnectionLost))
            return
        }
        client?.urlProtocol(self, didReceive: reply, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}

    /// URLSession hands a protocol the body as a stream.
    private static func body(of request: URLRequest) -> Data? {
        guard let stream = request.httpBodyStream else { return request.httpBody }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while true {
            let n = stream.read(&buffer, maxLength: buffer.count)
            guard n > 0 else { return data }
            data.append(contentsOf: buffer[..<n])
        }
    }
}

@Suite(.serialized) @MainActor struct LabelSaveTests {
    /// The answer to a save is lost and the retry is the same request:
    /// the labels are changed once, and the page shows them.
    @Test func aLostAnswerIsAskedForAgain() async throws {
        let model = try SessionModel(client: LabelStub.client(), id: "s", info: session([], revision: 0))
        LabelStub.server.withLock { $0.losesNext = true }
        var form = LabelForm(info: model.info)
        form.toggle(release)
        let lost = await model.save(form)
        #expect(lost.error?.summary.hasPrefix("The result is unknown.") == true)
        #expect(lost.form.canSave && lost.form.chosen == [release])

        let saved = await model.save(lost.form)
        #expect(saved.error == nil)
        #expect(model.info?.labels == [release] && model.info?.labelRevision == 1)
        let asked = LabelStub.server.withLock { $0.asked }
        #expect(asked.count == 2 && Set(asked).count == 1)
    }

    /// Desk changed the labels while the sheet was open: the save is
    /// refused, the change is shown, and saving again keeps both.
    @Test func aChangeMadeElsewhereIsShownBeforeItIsSavedOver() async throws {
        let model = try SessionModel(client: LabelStub.client(), id: "s", info: session([], revision: 0))
        var form = LabelForm(info: model.info)
        form.toggle(release)
        LabelStub.server.withLock { ($0.labels, $0.revision) = ([backend], 1) }

        let refused = await model.save(form)
        #expect(refused.error?.summary.hasPrefix("The labels changed elsewhere.") == true)
        #expect(LabelStub.server.withLock { $0.labels } == [backend], "nothing is overwritten")
        #expect(model.info?.labels == [backend])
        #expect(refused.form.chosen == [backend, release])

        let saved = await model.save(refused.form)
        #expect(saved.error == nil && model.info?.labels == [backend, release])
    }
}

/// Labels count only on a machine that says it keeps them; the ones to
/// pick from are those in use there. A server that begins to is asked for
/// its whole list again, though that list stays as it was.
@MainActor @Test func labelsAreOfTheMachineThatKeepsThem() async throws {
    let url = try #require(URL(string: "http://a.test:7448"))
    let lists = Lists()
    let model = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: url, token: ""))], fetch: lists.fetch)
    let info = { (capabilities: String) in
        try JSONDecoder().decode(ServerInfo.self, from: Data(#"{"api":12,"capabilities":[\#(capabilities)]}"#.utf8))
    }
    let row = try session([release, backend], revision: 2)
    func poll(_ fetched: SessionsModel.Fetched) async {
        let n = lists.requests.count
        let refresh = Task { await model.refresh() }
        await lists.settle(requests: n + 1)
        lists.answer(n, with: fetched)
        await refresh.value
    }
    try await poll(.init(sessions: [row], info: info(""), tag: "v1"))
    #expect(!model.keepsLabels(url) && model.labels(on: url).isEmpty)
    #expect(model.sessions.first?.labels == [])

    // the same list, from the server as it is after an upgrade.
    try await poll(.init(sessions: nil, info: info(#""session-labels-v1""#), tag: "v1"))
    #expect(model.keepsLabels(url))
    await poll(.init(sessions: [row], info: nil, tag: "v1"))
    #expect(lists.tags == [nil, "v1", nil])
    #expect(model.labels(on: url) == [backend, release])
    #expect(model.sessions.first?.labels == [backend, release])
}

/// A start names a label as its machine does: by the id it already has
/// there, never by another machine's project, and not at all on a machine
/// without labels.
@MainActor @Test func aStartUsesTheLabelsOfItsMachine() async throws {
    let hosts = ["a", "b"].map { URL(string: "http://\($0).test:7448")! }
    let lists = Lists()
    let model = SessionsModel(
        clients: hosts.map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) }, fetch: lists.fetch
    )
    let project = SessionLabel(id: "project:" + String(repeating: "a", count: 32), name: "ev")
    let refresh = Task { await model.refresh() }
    await lists.settle(requests: 2)
    for n in 0 ..< 2 {
        let isA = lists.requests[n] == hosts[0]
        try lists.answer(n, with: .init(
            sessions: [session(isA ? [project] : [SessionLabel(named: "ev"), backend], revision: 0)],
            info: labelsInfo(isA ? "a" : "b")
        ))
    }
    await refresh.value
    #expect(model.startLabels(on: hosts[0]) == [project])
    #expect(model.startLabels(on: nil).map(\.name) == ["backend", "ev"], "a name once, whichever machine it goes to")
    #expect(try model.labels([], startingOn: hosts[0]) == nil)
    #expect(try model.labels([SessionLabel(named: "ev"), release], startingOn: hosts[0]) == [project, release])
    #expect(try model.labels([project], startingOn: hosts[1]) == [SessionLabel(named: "ev")])
    let older = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: hosts[0], token: ""))], fetch: lists.fetch)
    #expect(try older.labels([], startingOn: hosts[0]) == nil)
    #expect(throws: StartRefusal.self) { try older.labels([release], startingOn: hosts[0]) }
}

@MainActor private struct LabelRetryFixture {
    let owner: URL
    let target: URL
    let lists = Lists()
    let model: SessionsModel
    let attempt: Attempt
    let sent = SessionLabel(id: "project:" + String(repeating: "b", count: 32), name: "release")
    let foreign = SessionLabel(id: "project:" + String(repeating: "c", count: 32), name: "release")
    let distinct = SessionLabel(id: "project:" + String(repeating: "d", count: 32), name: "release")

    init() throws {
        let owner = try #require(URL(string: "http://owner.test:7448"))
        self.owner = owner
        target = try #require(URL(string: "http://other.test:7448"))
        let pairing = Endpoint(baseURL: owner, token: "", pairing: "original")
        model = SessionsModel(clients: [EvClient(endpoint: pairing)], fetch: lists.fetch)
        let chosen = SessionLabel(id: "project:" + String(repeating: "a", count: 32), name: "release")
        var attempt = Attempt.next(
            after: nil, place: .ownFolder, project: nil, labels: [chosen], chosen: nil, target: owner
        )
        attempt.labels = [sent]
        attempt.pairing = pairing
        attempt.uncertain = true
        self.attempt = attempt
    }

    func poll(_ labels: [SessionLabel]?) async throws {
        let n = lists.requests.count
        let refresh = Task { await model.refresh(only: owner) }
        await lists.settle(requests: n + 1)
        if let labels {
            try lists.answer(n, with: .init(sessions: [session(labels, revision: n)], info: labelsInfo()))
        } else {
            lists.fail(n)
        }
        await refresh.value
    }

    func match(_ label: SessionLabel) -> Attempt.Match {
        attempt.match(place: .ownFolder, project: nil, labels: [label], live: false, chosen: nil) {
            model.labelsForRetry([label], after: $0)
        }
    }

    func next(_ label: SessionLabel) -> Attempt {
        Attempt.next(
            after: attempt, place: .ownFolder, project: nil, labels: [label], chosen: nil, target: target
        ) { model.labelsForRetry([label], after: $0) }
    }
}

/// The list's ordinary create mapping can invent a fallback ID. That is
/// not evidence of changed intent after an uncertain create.
@MainActor @Test func aChangedRepresentativeNeedsEvidenceFromTheOriginalPairing() async throws {
    let fixture = try LabelRetryFixture()
    let (sent, foreign, distinct) = (fixture.sent, fixture.foreign, fixture.distinct)
    let (attempt, model, owner) = (fixture.attempt, fixture.model, fixture.owner)

    // the original create may have landed after the last list. A fallback
    // would be a new ID, even though the user has not selected a new label.
    try await fixture.poll([])
    #expect(fixture.match(foreign) == .unresolved)
    #expect(fixture.next(foreign) == attempt)

    // a unique different name match, without the sent ID, is still not
    // proof: the owner may not yet have listed the session just created.
    try await fixture.poll([distinct])
    #expect(fixture.match(foreign) == .unresolved)
    #expect(fixture.next(foreign) == attempt)

    // now the owner has provided positive evidence of the sent ID.
    try await fixture.poll([sent])
    #expect(fixture.match(foreign) == .same)
    #expect(fixture.next(foreign) == attempt)

    // the replacement tap was for the saved attempt. A poll while the
    // replacement is being saved can make the same representative distinct.
    let start = SessionStart()
    start.resumeChoice = (attempt.id, true)
    let tapped = start.payload(resuming: attempt, draft: Draft(text: "new draft", revision: 1), photos: DraftPhotos())
    #expect(tapped.replacing == attempt.id)
    try tapped.checkReplacement(resuming: attempt)
    try await fixture.poll([sent, foreign])
    #expect(fixture.match(foreign) == .different)
    let afterPoll = fixture.match(foreign) == .same ? attempt : nil
    #expect(throws: StartRefusal.self) { try tapped.checkReplacement(resuming: afterPoll) }
    #expect(throws: StartRefusal.self) { try tapped.checkReplacement(resuming: fixture.next(foreign)) }

    try await fixture.poll([sent, distinct])
    #expect(fixture.match(distinct) == .different)
    #expect(fixture.next(distinct).id != attempt.id)
    #expect(fixture.match(foreign) == .unresolved, "two same-name IDs do not identify a foreign one")

    // a failed poll retains labels, but cannot prove changed intent.
    try await fixture.poll(nil)
    #expect(model.labels(on: owner).count == 2)
    #expect(fixture.match(distinct) == .unresolved)
    #expect(fixture.next(distinct) == attempt)

    // the same address under another pairing must not interpret this start.
    model.reconcile([EvClient(endpoint: Endpoint(baseURL: owner, token: "", pairing: "replacement"))])
    try await fixture.poll([sent, distinct])
    #expect(model.machines.first?.error == nil)
    #expect(fixture.match(distinct) == .unresolved)
    #expect(fixture.next(distinct) == attempt)
}
