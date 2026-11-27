@testable import ev
import EvKit
import Foundation
import Testing

@MainActor struct PullDiscussionTests {
    @Test func repositoryCaseAliasesShareOneCoordinator() {
        let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://alias.test")!, token: "fixture"))
        let model = SessionsModel(clients: [client])
        let first = model.pullDiscussion(client: client, repository: .init(owner: "Fixture", name: "APP"), number: 42)
        let alias = model.pullDiscussion(client: client, repository: .init(owner: "fixture", name: "app"), number: 42)
        #expect(first === alias)
    }

    @Test func anotherBoardsMenuCannotSendAfterTerminalSettlement() async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let endpoint = Endpoint(baseURL: URL(string: "http://boards.test")!, token: "fixture")
        var posts = 0
        func board() -> PullDiscussion {
            let discussion = PullDiscussion(fetch: { try Self.detail() }, isOwner: { true })
            discussion.configureWrites(
                client: EvClient(endpoint: endpoint), repository: .init(owner: "o", name: "r"),
                number: 3, directory: directory, submit: { operation in
                    posts += 1
                    return .init(id: operation.id, phase: "rejected")
                }
            )
            return discussion
        }
        let a = board()
        let b = board()
        await a.open()
        await b.open()
        let target = try #require(a.shown.value?.threads?.first?.resolutionTarget)
        let first = try #require(a.intent(root: 9, target: target))
        let held = try #require(b.intent(root: 9, target: target))
        await a.send(first, placementIsCurrent: { true })
        #expect(a.record(root: 9, node: "node") == nil)
        await b.send(held, placementIsCurrent: { true })
        #expect(posts == 1)
        #expect(b.intent(root: 9, target: target) == nil)
        await b.refresh()
        #expect(b.intent(root: 9, target: target) != nil)
    }

    @Test func anotherBoardRefreshesPendingAndDiscardsAReadOverSettlement() async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let endpoint = Endpoint(baseURL: URL(string: "http://board-refresh.test")!, token: "fixture")
        let repo = GitHub.Repository(owner: "o", name: "r")
        let a = PullDiscussion(fetch: { try Self.detail() }, isOwner: { true })
        a.configureWrites(client: EvClient(endpoint: endpoint), repository: repo, number: 3, directory: directory,
                          submit: { .init(id: $0.id, phase: "unknown") },
                          lookup: { .init(id: $0, phase: "rejected") })
        var reads = 0
        var onRead: ((Int) async -> Void)?
        let b = PullDiscussion(fetch: {
            reads += 1
            let asked = reads
            await onRead?(asked)
            return try Self.detail(title: "read \(asked)")
        }, isOwner: { true })
        b.configureWrites(client: EvClient(endpoint: endpoint), repository: repo, number: 3, directory: directory)
        await a.open()
        await b.open()
        let target = try #require(a.shown.value?.threads?.first?.resolutionTarget)
        let intent = try #require(a.intent(root: 9, target: target))
        await a.send(intent, placementIsCurrent: { true })
        let entry = try #require(a.record(root: 9, node: "node"))
        await b.refresh()
        #expect(b.record(root: 9, node: "node")?.operation.id == entry.operation.id)
        #expect(b.intent(root: 9, target: target) == nil)
        onRead = { asked in
            if asked == 3 { await a.check(entry) }
            if asked == 4 { #expect(b.shown.value?.item.title == "read 2") }
        }
        await b.refresh()
        onRead = nil
        #expect(reads == 4)
        #expect(b.shown.value?.item.title == "read 4")
        #expect(b.record(root: 9, node: "node") == nil)
        #expect(b.intent(root: 9, target: target) != nil)
    }

    @Test func initialReadExhaustionCanBeRetried() async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let endpoint = Endpoint(baseURL: URL(string: "http://epoch.test")!, token: "fixture")
        let repo = GitHub.Repository(owner: "o", name: "r")
        let a = PullDiscussion(fetch: { try Self.detail() }, isOwner: { true })
        a.configureWrites(client: EvClient(endpoint: endpoint), repository: repo, number: 3, directory: directory,
                          submit: { .init(id: $0.id, phase: "unknown") },
                          lookup: { .init(id: $0, phase: "rejected") })
        await a.open()
        let target = try #require(a.shown.value?.threads?.first?.resolutionTarget)
        let intent = try #require(a.intent(root: 9, target: target))
        var reads = 0
        let b = PullDiscussion(fetch: {
            reads += 1
            if reads == 1 { await a.send(intent, placementIsCurrent: { true }) }
            if reads == 2, let entry = a.record(root: 9, node: "node") { await a.check(entry) }
            return try Self.detail(title: "read \(reads)")
        }, isOwner: { true })
        b.configureWrites(client: EvClient(endpoint: endpoint), repository: repo, number: 3, directory: directory)
        await b.open()
        #expect(reads == 2)
        if case .failed = b.shown.phase {} else { Issue.record("Expected a recoverable initial read failure") }
        #expect(b.shown.value == nil)
        #expect(b.intent(root: 9, target: target) == nil)
        await b.refresh()
        #expect(reads == 3)
        #expect(b.shown.value?.item.title == "read 3")
        #expect(b.intent(root: 9, target: target) != nil)
    }

    @Test func missingAcknowledgementSurvivesRelaunchAndDoesNotResend() async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://owner.test")!, token: "fixture"))
        let repo = GitHub.Repository(owner: "o", name: "r")
        var posts: [GitHub.Operation] = []
        var lookups: [String] = []
        var phase = "missing"
        func make() -> PullDiscussion {
            let discussion = PullDiscussion(fetch: { try Self.detail() }, isOwner: { true })
            discussion.configureWrites(client: client, repository: repo, number: 3, directory: directory, submit: {
                posts.append($0)
                throw URLError(.networkConnectionLost)
            }, lookup: { id in
                lookups.append(id)
                if phase == "missing" { throw EvError(status: 404, code: "not_found", message: "missing") }
                let decoder = JSONDecoder()
                decoder.keyDecodingStrategy = .convertFromSnakeCase
                return try decoder.decode(GitHub.OperationStatus.self, from: Data("""
                {"id":"\(id)","phase":"\(phase)","receipt":{"number":3,"comment_id":9,"thread_id":"node","resolved":true}}
                """.utf8))
            })
            return discussion
        }
        let first = make()
        await first.open()
        let target = try #require(first.shown.value?.threads?.first?.resolutionTarget)
        let intent = try #require(first.intent(root: 9, target: target))
        await first.send(intent, placementIsCurrent: { true })
        await first.send(intent, placementIsCurrent: { true })
        let id = try #require(posts.first?.id)
        let reopened = make()
        await reopened.open()
        let entry = try #require(reopened.record(root: 9, node: "node"))
        #expect(entry.operation.id == id)
        await reopened.check(entry)
        #expect(reopened.record(root: 9, node: "node")?.acknowledged == false)
        phase = "unknown"
        await reopened.check(entry)
        #expect(reopened.record(root: 9, node: "node")?.acknowledged == true)
        #expect(reopened.intent(root: 9, target: target) == nil)
        phase = "applied"
        await reopened.check(entry)
        #expect(reopened.record(root: 9, node: "node") == nil)
        #expect(lookups == [id, id, id])
        #expect(posts.count == 1)
    }

    private static func detail(title: String = "t") throws -> GitHub.Detail {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(GitHub.Detail.self, from: Data("""
        {"repository":"o/r","viewer":{"login":"me","permission":"write"},"complete":true,"comments":[],
        "item":{"id":1,"number":3,"kind":"pull","title":"\(title)","state":"open"},
        "threads":[{"id":9,"outdated":false,"comments":[],"resolved":false,
        "resolution_target":{"thread_id":"node","viewer_can_resolve":true,"viewer_can_unresolve":true}}]}
        """.utf8))
    }
}
