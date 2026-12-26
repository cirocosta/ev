@testable import ev
import EvKit
import Foundation
import Testing

@MainActor struct PullDiscussionTests {
    @Test func repositoryCaseAliasesShareOneCoordinator() throws {
        let client = try EvClient(endpoint: Endpoint(
            baseURL: #require(URL(string: "http://alias.test")),
            token: "fixture"
        ))
        let model = SessionsModel(clients: [client])
        let first = model.pullDiscussion(client: client, repository: .init(owner: "Fixture", name: "APP"), number: 42)
        let alias = model.pullDiscussion(client: client, repository: .init(owner: "fixture", name: "app"), number: 42)
        #expect(first === alias)
    }

    enum HeldRevocation: CaseIterable, Sendable {
        case none, cancellation, owner, placement, admissionFailure, provedAbsent, cleanupFailure
    }

    @Test(arguments: HeldRevocation.allCases)
    func heldAdmissionDoesNotBlockAnotherBoard(revoke: HeldRevocation) async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let (entered, signal) = AsyncStream<Void>.makeStream()
        let release = DispatchSemaphore(value: 0)
        var ownsDiscussion = true
        var posts: [String] = []
        let fixture = try await heldBoards(
            directory: directory, revoke: revoke, gate: (signal, release), isOwner: { ownsDiscussion }, submit: {
                posts.append($0.id)
                return .init(id: $0.id, phase: "unknown")
            }
        )
        let (a, b) = (fixture.original, fixture.other)
        let changes = fixture.changes
        let backup = directory.appendingPathExtension("backup")
        defer { try? FileManager.default.removeItem(at: backup) }
        var placementChecks = 0
        let sending = Task {
            await a.send(fixture.first, placementIsCurrent: {
                placementChecks += 1
                if revoke == .cleanupFailure, placementChecks == 2 {
                    blockAdmissionCleanup(for: a, directory: directory, backup: backup)
                    return false
                }
                return changes.structuralPlacementTicket == fixture.placement
            })
        }
        for await _ in entered {
            #expect(a.pending.isEmpty)
            #expect(b.intent(root: 9, target: fixture.target) == nil)
            await b.send(fixture.competing, placementIsCurrent: { true })
            #expect(posts.isEmpty)
            switch revoke {
            case .none, .cleanupFailure, .provedAbsent: break
            case .cancellation: sending.cancel()
            case .owner: ownsDiscussion = false
            case .admissionFailure:
                failAdmission(at: directory)
            case .placement:
                await retirePlacement(in: changes)
            }
            release.signal()
        }
        await sending.value
        #expect(posts.count == (revoke == .none ? 1 : 0))
        try await checkAdmissionResult(revoke, boards: fixture, directory: directory, postedIDs: posts)
    }

    private struct HeldBoards {
        let original: PullDiscussion
        let other: PullDiscussion
        let changes: PullChangesModel
        let target: GitHub.ResolutionTarget
        let first: PullDiscussion.Intent
        let competing: PullDiscussion.Intent
        let placement: Int
    }

    private func heldBoards(
        directory: URL, revoke: HeldRevocation, gate: (AsyncStream<Void>.Continuation, DispatchSemaphore),
        isOwner: @escaping () -> Bool, submit: @escaping (GitHub.Operation) async throws -> GitHub.OperationStatus
    ) async throws -> HeldBoards {
        let (signal, release) = gate
        let client = try EvClient(endpoint: Endpoint(
            baseURL: #require(URL(string: "http://held.test")),
            token: "fixture"
        ))
        let repo = GitHub.Repository(owner: "o", name: "r")
        let a = PullDiscussion(fetch: { try Self.detail() }, isOwner: isOwner)
        let b = PullDiscussion(fetch: { try Self.detail() }, isOwner: { true })
        a.configureWrites(
            client: client,
            repository: repo,
            number: 3,
            directory: directory,
            submit: submit,
            beforeAdmission: {
                signal.yield(())
                signal.finish()
                guard release.wait(timeout: .now() + 10) == .success else {
                    Issue.record("Writer was not explicitly released")
                    throw URLError(.timedOut)
                }
                if revoke == .provedAbsent {
                    throw URLError(.cannotWriteToFile)
                }
            }
        )
        b.configureWrites(client: client, repository: repo, number: 3, directory: directory)
        await a.open()
        await b.open()
        let target = try #require(a.shown.value?.threads?.first?.resolutionTarget)
        let first = try #require(a.intent(root: 9, target: target))
        let competing = try #require(b.intent(root: 9, target: target))
        let changes = PullChangesModel(page: { page in
            try files([page == 1 ? "a.swift" : "b.swift"], head: page == 1 ? "h1" : "h2", next: page == 1 ? 2 : nil)
        }, detail: { try Self.detail() })
        changes.shared = a
        await changes.open()
        let placement = try #require(changes.structuralPlacementTicket)
        return HeldBoards(
            original: a, other: b, changes: changes, target: target, first: first, competing: competing,
            placement: placement
        )
    }

    private func blockAdmissionCleanup(for a: PullDiscussion, directory: URL, backup: URL) {
        if let entry = a.record(root: 9, node: "node") {
            #expect(!a.canCheck(entry))
        } else {
            Issue.record("Expected durable admission before cleanup")
        }
        do {
            try FileManager.default.moveItem(at: directory, to: backup)
            try Data().write(to: directory)
        } catch { Issue.record("Could not set up cleanup failure: \(error)") }
    }

    private func failAdmission(at directory: URL) {
        // a file at the directory path makes the durable write fail.
        do {
            try Data().write(to: directory)
        } catch {
            Issue.record("Could not set up journal failure: \(error)")
        }
    }

    private func retirePlacement(in changes: PullChangesModel) async {
        await changes.more()
        #expect(changes.stale)
        #expect(changes.structuralPlacementTicket == nil)
        #expect(changes.threads["a.swift"] != nil)
    }

    private func checkAdmissionResult(
        _ revoke: HeldRevocation, boards: HeldBoards, directory: URL, postedIDs: [String]
    ) async throws {
        let (a, b) = (boards.original, boards.other)
        let target = boards.target
        let backup = directory.appendingPathExtension("backup")
        if revoke == .cleanupFailure {
            let entry = try #require(a.record(root: 9, node: "node"))
            #expect(a.canCheck(entry))
            try FileManager.default.removeItem(at: directory)
            try FileManager.default.moveItem(at: backup, to: directory)
            await b.refresh()
            #expect(b.record(root: 9, node: "node")?.operation.id == entry.operation.id)
            #expect(b.intent(root: 9, target: target) == nil)
            return
        }
        await b.refresh()
        if revoke != .admissionFailure {
            #expect(b.pending.map(\.operation.id) == postedIDs)
        }
        if revoke == .provedAbsent {
            #expect(a.record(root: 9, node: "node") == nil)
        }
        if revoke == .admissionFailure {
            let uncertain = try #require(a.record(root: 9, node: "node"))
            #expect(a.canCheck(uncertain))
            #expect(b.record(root: 9, node: "node")?.operation.id == uncertain.operation.id)
            #expect(a.notice[9] != nil)
            #expect(b.shown.value?.item.title == "t")
            #expect(b.intent(root: 9, target: target) == nil)
            try FileManager.default.removeItem(at: directory)
            await b.refresh()
            #expect(b.intent(root: 9, target: target) != nil)
        }
    }

    @Test func anotherBoardsMenuCannotSendAfterTerminalSettlement() async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let endpoint = try Endpoint(baseURL: #require(URL(string: "http://boards.test")), token: "fixture")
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
        let endpoint = try Endpoint(baseURL: #require(URL(string: "http://board-refresh.test")), token: "fixture")
        let repo = GitHub.Repository(owner: "o", name: "r")
        let a = PullDiscussion(fetch: { try Self.detail() }, isOwner: { true })
        a.configureWrites(
            client: EvClient(endpoint: endpoint),
            repository: repo,
            number: 3,
            directory: directory,
            submit: { .init(id: $0.id, phase: "unknown") },
            lookup: { .init(id: $0, phase: "rejected") }
        )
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
            if asked == 3 {
                await a.check(entry)
            }
            if asked == 4 {
                #expect(b.shown.value?.item.title == "read 2")
            }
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
        let endpoint = try Endpoint(baseURL: #require(URL(string: "http://epoch.test")), token: "fixture")
        let repo = GitHub.Repository(owner: "o", name: "r")
        let a = PullDiscussion(fetch: { try Self.detail() }, isOwner: { true })
        a.configureWrites(
            client: EvClient(endpoint: endpoint),
            repository: repo,
            number: 3,
            directory: directory,
            submit: { .init(id: $0.id, phase: "unknown") },
            lookup: { .init(id: $0, phase: "rejected") }
        )
        await a.open()
        let target = try #require(a.shown.value?.threads?.first?.resolutionTarget)
        let intent = try #require(a.intent(root: 9, target: target))
        var reads = 0
        let b = PullDiscussion(fetch: {
            reads += 1
            if reads == 1 {
                await a.send(intent, placementIsCurrent: { true })
            }
            if reads == 2, let entry = a.record(root: 9, node: "node") {
                await a.check(entry)
            }
            return try Self.detail(title: "read \(reads)")
        }, isOwner: { true })
        b.configureWrites(client: EvClient(endpoint: endpoint), repository: repo, number: 3, directory: directory)
        await b.open()
        #expect(reads == 2)
        if case .failed = b.shown.phase {} else {
            Issue.record("Expected a recoverable initial read failure")
        }
        #expect(b.shown.value == nil)
        #expect(b.intent(root: 9, target: target) == nil)
        await b.refresh()
        #expect(reads == 3)
        #expect(b.shown.value?.item.title == "read 3")
        #expect(b.intent(root: 9, target: target) != nil)
    }
}

extension PullDiscussionTests {
    @Test(arguments: [false, true])
    func missingAcknowledgementSurvivesRelaunchAndDoesNotResend(cancelAfterDispatch: Bool) async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let client = try EvClient(endpoint: Endpoint(
            baseURL: #require(URL(string: "http://owner.test")),
            token: "fixture"
        ))
        let repo = GitHub.Repository(owner: "o", name: "r")
        var posts: [GitHub.Operation] = []
        var lookups: [String] = []
        var phase = "missing"
        let (dispatched, notifyDispatch) = AsyncStream<Void>.makeStream()
        let (waitForCancel, finishWait) = AsyncStream<Void>.makeStream()
        defer { finishWait.finish() }
        func make(node: String = "node") -> PullDiscussion {
            let discussion = PullDiscussion(fetch: { try Self.detail(node: node) }, isOwner: { true })
            discussion.configureWrites(client: client, repository: repo, number: 3, directory: directory, submit: {
                posts.append($0)
                if cancelAfterDispatch {
                    notifyDispatch.yield(())
                    notifyDispatch.finish()
                    for await _ in waitForCancel {}
                    try Task.checkCancellation()
                }
                throw URLError(.networkConnectionLost)
            }, lookup: { id in
                lookups.append(id)
                return try Self.lookupStatus(id: id, phase: phase)
            })
            return discussion
        }
        let first = make()
        await first.open()
        let target = try #require(first.shown.value?.threads?.first?.resolutionTarget)
        let intent = try #require(first.intent(root: 9, target: target))
        let sending = Task { await first.send(intent, placementIsCurrent: { true }) }
        if cancelAfterDispatch {
            for await _ in dispatched {
                sending.cancel()
            }
        }
        await sending.value
        await first.send(intent, placementIsCurrent: { true })
        let id = try #require(posts.first?.id)
        let reopened = make(node: "replacement")
        try await checkReopened(reopened, originalTarget: target, id: id) { phase = $0 }
        #expect(lookups == [id, id, id])
        #expect(posts.count == 1)
    }

    private func checkReopened(
        _ reopened: PullDiscussion, originalTarget target: GitHub.ResolutionTarget, id: String,
        setPhase: (String) -> Void
    ) async throws {
        await reopened.open()
        let newTarget = try #require(reopened.shown.value?.threads?.first?.resolutionTarget)
        #expect(newTarget.threadId == "replacement")
        #expect(reopened.record(root: 9, node: newTarget.threadId) == nil)
        #expect(reopened.intent(root: 9, target: newTarget) == nil)
        let entry = try #require(reopened.record(root: 9))
        #expect(entry.operation.threadId == "node")
        #expect(reopened.canCheck(entry))
        #expect(entry.operation.id == id)
        await reopened.check(entry)
        #expect(reopened.record(root: 9, node: "node")?.acknowledged == false)
        setPhase("unknown")
        await reopened.check(entry)
        #expect(reopened.record(root: 9, node: "node")?.acknowledged == true)
        #expect(reopened.intent(root: 9, target: target) == nil)
        setPhase("applied")
        await reopened.check(entry)
        #expect(reopened.record(root: 9, node: "node") == nil)
    }

    private nonisolated static func lookupStatus(id: String, phase: String) throws -> GitHub.OperationStatus {
        if phase == "missing" {
            throw EvError(status: 404, code: "not_found", message: "missing")
        }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(GitHub.OperationStatus.self, from: Data("""
        {"id":"\(id)","phase":"\(phase)",
         "receipt":{"number":3,"comment_id":9,"thread_id":"node","resolved":true}}
        """.utf8))
    }

    private nonisolated static func detail(title: String = "t", node: String = "node") throws -> GitHub.Detail {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(GitHub.Detail.self, from: Data("""
        {"repository":"o/r","viewer":{"login":"me","permission":"write"},"complete":true,"comments":[],
        "item":{"id":1,"number":3,"kind":"pull","title":"\(title)","state":"open"},
        "head_sha":"h1","base_sha":"b1",
        "threads":[{"id":9,"path":"a.swift","line":1,"outdated":false,"comments":[],"resolved":false,
        "resolution_target":{"thread_id":"\(node)","viewer_can_resolve":true,"viewer_can_unresolve":true}}]}
        """.utf8))
    }
}
