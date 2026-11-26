@testable import EvKit
import Foundation
import Testing

// Fixture evidence for the GitHub pages' state machines: each test plays
// an interleaving the TLA+ models in specs/github explore.

private let server = URL(string: "http://127.0.0.1:7448")!
private let repo = GitHub.Repository(owner: "o", name: "r")

private func item(_ id: Int, kind: GitHub.Kind = .issue, state: String = "open") -> GitHub.Item {
    GitHub.Item(id: id, number: id, kind: kind, title: "item \(id)", state: state)
}

private func page(_ ids: [Int], kind: GitHub.Kind = .issue, next: Int? = nil, state: String = "open") -> GitHub.Page {
    GitHub.Page(
        repository: repo.fullName, kind: kind, state: "open", page: 1, next: next,
        items: ids.map { item($0, kind: kind, state: state) }
    )
}

struct ListModelTests {
    let issues = GitHub.ListQuery(server: server, repository: repo, kind: .issue, state: "open")
    let pulls = GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "open")

    @Test func aSavedPrefixCannotPageUntilTheFirstPageIsChecked() {
        var model = GitHub.ListModel()
        let ticket = model.open(issues)
        model.seed(page([1, 2, 3], next: 2), for: ticket)
        #expect(model.rows.map(\.id) == [1, 2, 3])
        #expect(model.next == nil)
        #expect(model.reachedEnd() == nil)
        var fresh = page([4, 2, 3], next: 5)
        fresh.items[1].title = "changed"
        model.apply(ticket, .success(fresh), visible: [2, 3])
        #expect(model.rows.map(\.id) == [4, 2, 3])
        #expect(model.rows[1].title == "changed")
        #expect(model.anchor?.id == 2)
        #expect(model.wantsMore)
        #expect(model.more()?.cursor == 5)
    }

    @Test func aFailedFirstCheckRetainsRowsUntilAccessIsDenied() throws {
        var model = GitHub.ListModel()
        let ticket = model.open(issues)
        model.seed(page([1], next: 3), for: ticket)
        model.apply(ticket, .failure(URLError(.timedOut)))
        #expect(model.rows.map(\.id) == [1])
        #expect(model.next == nil)
        let next = model.more()
        let retry = try #require(next)
        #expect(retry.cursor == 1)
        model.apply(retry, .failure(EvError(status: 404, code: "not_found", message: "gone")))
        #expect(model.rows.isEmpty)
    }

    @Test func aManualRefreshRechecksTheTailEvenWhenTheFirstPageIsUnchanged() throws {
        var model = GitHub.ListModel()
        let first = page([1], next: 2)
        model.apply(model.open(issues), .success(first))
        let more = model.more()
        try model.apply(#require(more), .success(page([2])))
        let automatic = model.refresh(keepingTail: true)
        try model.apply(#require(automatic), .success(first))
        #expect(model.rows.map(\.id) == [1, 2])
        let manual = model.refresh()
        try model.apply(#require(manual), .success(first))
        #expect(model.rows.map(\.id) == [1])
        #expect(model.next == 2)
    }

    @Test func openingJoinsPrefetchAndRefreshDenialClearsThePairingsCache() async throws {
        let body = #"{"repository":"o/r","kind":"issue","state":"open","page":1,"next":null,"items":[]}"#
        let client = ServerStub.client { count, _ in
            if count == 0 {
                return ServerStub.Answer(body: Data(body.utf8))
            }
            return ServerStub.Answer(status: 401, body: Data())
        }
        var model = GitHub.ListModel()
        let ticket = model.open(issues)
        async let prefetched: Void = client.prefetchGitHubOpen(issues)
        let response = await client.githubList(for: ticket)
        await prefetched
        try model.apply(ticket, #require(response))
        #expect(ServerStub.requests(of: client).count == 1)
        #expect(await client.savedGitHubOpen(issues) != nil)
        let next = model.refresh()
        let refresh = try #require(next)
        _ = await client.githubList(for: refresh)
        #expect(ServerStub.requests(of: client).count == 2)
        #expect(await client.savedGitHubOpen(issues) == nil)
    }

    @Test func repositoryDecodesKnownZeroAndLegacyMissingCounts() async throws {
        let bodies = [
            """
            {"viewer":{"login":"fixture","permission":"read","default_branch":"main"},"open_issues":0,"open_pulls":17}
            """,
            #"{"viewer":{"login":"fixture","permission":"read"}}"#,
        ]
        let client = ServerStub.client { index, _ in ServerStub.Answer(body: Data(bodies[index].utf8)) }
        let current = try await client.githubRepository(repo)
        #expect(current.viewer?.defaultBranch == "main")
        #expect(current.openIssues == 0)
        #expect(current.openPulls == 17)
        let old = try await client.githubRepository(repo)
        #expect(old.openIssues == nil)
        #expect(old.openPulls == nil)
    }

    @Test func aGitHubIssueKeepsItsTypedSourceBesideTheCheckout() throws {
        let issue = try #require(EvClient.GitHubIssueInput(
            number: 7, address: "https://github.com/o/r/issues/7", repository: repo
        ))
        let checkout = EvClient.Repository(url: "https://github.com/o/issue-7", branch: "main")
        #expect(EvClient.sessionInputs([checkout], issues: [issue]) == [
            ["name": "issue-7", "repository": checkout.url, "branch": "main"],
            ["name": "issue-7-2", "github_issue": issue.url.absoluteString],
        ])
        #expect(EvClient.GitHubIssueInput(
            number: 7, address: "https://github.com/o/r/issues/7?query=x", repository: repo
        ) == nil)
    }

    @Test func aLatePageOfAnEarlierListIsDropped() {
        var model = GitHub.ListModel()
        let first = model.open(issues)
        _ = model.open(pulls)
        let again = model.open(issues)
        // A -> B -> A: the first A's page arrives after the second A began.
        let r1 = model.apply(first, .success(page([1, 2])))
        #expect(!r1)
        #expect(model.rows.isEmpty)
        let r2 = model.apply(again, .success(page([3])))
        #expect(r2)
        #expect(model.rows.map(\.id) == [3])
    }

    @Test func aFailedNextPageKeepsTheRowsAndItsCursor() throws {
        var model = GitHub.ListModel()
        let first = model.open(issues)
        model.apply(first, .success(page([1, 2], next: 2)))
        let secondTicket = model.more()
        let second = try #require(secondTicket)
        model.apply(second, .failure(URLError(.timedOut)))
        #expect(model.rows.map(\.id) == [1, 2])
        #expect(model.pageError != nil)
        #expect(model.next == 2)
        let retryTicket = model.more()
        let retry = try #require(retryTicket)
        #expect(retry.cursor == 2)
        // rows repeated across pages are shown once.
        model.apply(retry, .success(page([2, 3])))
        #expect(model.rows.map(\.id) == [1, 2, 3])
    }

    @Test func aPageOfOnlyPullRequestsAsksForTheNext() {
        var model = GitHub.ListModel()
        let first = model.open(issues)
        model.apply(first, .success(page([], next: 2)))
        #expect(model.wantsMore)
        #expect(model.phase == .ready)
    }

    @Test func aDenialClearsWhatWasShown() throws {
        var model = GitHub.ListModel()
        let first = model.open(issues)
        model.apply(first, .success(page([1], next: 2)))
        let secondTicket = model.more()
        let second = try #require(secondTicket)
        model.apply(second, .failure(EvError(status: 403, code: "forbidden", message: "no")))
        #expect(model.rows.isEmpty)
    }

    @Test func aMergedPullRequestIsNeverShownAsMerelyClosed() throws {
        var model = GitHub.ListModel()
        let first = model.open(pulls)
        model.apply(first, .success(page([5], kind: .pull, state: "merged")))
        let againTicket = model.refresh()
        let again = try #require(againTicket)
        model.apply(again, .success(page([5], kind: .pull, state: "closed")))
        #expect(model.rows.first?.state == "merged")
    }
}

struct DraftTests {
    let target = GitHub.DraftTarget(server: server, repository: repo, purpose: "comment", kind: .issue, number: 7)

    private func comment(_ id: String, _ body: String) -> GitHub.Operation {
        var operation = GitHub.Operation(id: id, kind: "comment.create")
        operation.number = 7
        operation.body = body
        return operation
    }

    @Test func aConfirmationClearsOnlyTheRevisionItConfirms() {
        var draft = GitHub.Draft(target: target)
        draft.edit(body: "A")
        let sent = draft.send { comment($0, "A") }
        draft.edit(body: "B")
        let done = draft.settle(GitHub.OperationStatus(id: sent.id, phase: "applied"))
        #expect(!done)
        #expect(draft.body == "B", "what was typed after sending stays")
        #expect(draft.submission == nil)
    }

    @Test func aRefusedRetryCannotRejectThePreviousPost() throws {
        let shelf = GitHub.DraftShelf(url: FileManager.default.temporaryDirectory
            .appendingPathComponent("drafts-\(UUID().uuidString).json"))
        defer { try? FileManager.default.removeItem(at: shelf.url) }
        var draft = GitHub.Draft(target: target, body: "once")
        let first = draft.send { comment($0, "once") }
        try shelf.save([draft]) // app stops after the POST is accepted, before the receipt
        var resumed = try #require(shelf.load().first)
        let retry = resumed.send { comment($0, "once") }
        #expect(retry == first)
        resumed.failed(EvError(status: 401, code: "unauthorized", message: "Pair again"), operation: retry.id)
        #expect(resumed.isUnknown)
        let stillFirst = resumed.send { comment($0, "twice") }
        #expect(stillFirst == first)
        resumed.abandon()
        let replacement = resumed.send { comment($0, "twice") }
        #expect(replacement.id != first.id)
    }

    @Test func aSecondTapObservesTheFirstWrite() {
        var draft = GitHub.Draft(target: target)
        draft.edit(body: "once")
        let first = draft.send { comment($0, "once") }
        let second = draft.send { comment($0, "once") }
        #expect(first.id == second.id)
    }

    @Test func anUnknownWriteIsNeverResentUnderANewId() {
        var draft = GitHub.Draft(target: target)
        draft.edit(body: "x")
        let first = draft.send { comment($0, "x") }
        draft.settle(GitHub.OperationStatus(
            id: first.id, phase: "unknown", error: GitHub.Failure(code: "unknown", message: "lost")
        ))
        #expect(draft.isUnknown)
        let resent = draft.send { comment($0, "x") }
        #expect(resent.id == first.id)
        draft.abandon()
        let anew = draft.send { comment($0, "x") }
        #expect(anew.id != first.id, "only the person sends anew")
    }

    @Test func aConflictKeepsTheDraftBesideTheRemoteText() {
        var draft = GitHub.Draft(target: target, body: "mine", base: GitHub.Expect(body: "original"))
        let sent = draft.send { comment($0, "mine") }
        draft.settle(GitHub.OperationStatus(
            id: sent.id, phase: "rejected", error: GitHub.Failure(code: "conflict", message: "changed"),
            current: GitHub.Expect(body: "theirs")
        ))
        #expect(draft.body == "mine")
        #expect(draft.submission?.outcome == .conflict(GitHub.Expect(body: "theirs")))
    }

    @Test func aRelaunchFindsTheWriteInFlight() throws {
        let shelf = GitHub.DraftShelf(url: FileManager.default.temporaryDirectory
            .appendingPathComponent("drafts-\(UUID().uuidString).json"))
        var draft = GitHub.Draft(target: target)
        draft.edit(body: "uncertain")
        let sent = draft.send { comment($0, "uncertain") }
        try shelf.save([draft])
        var relaunched = try #require(shelf.load().first)
        let found = relaunched.send { comment($0, "uncertain") }
        #expect(found.id == sent.id)
        let r3 = relaunched.settle(GitHub.OperationStatus(id: sent.id, phase: "applied"))
        #expect(r3)
    }
}

struct LogModelTests {
    private func key(attempt: Int, job: Int, head: String = "h1") -> GitHub.JobKey {
        GitHub.JobKey(server: server, repository: repo, headSha: head, runId: 9, attempt: attempt, jobId: job)
    }

    private func log(attempt: Int, job: Int, text: String) -> GitHub.Log {
        GitHub.Log(
            job: GitHub.Job(
                id: job,
                runId: 9,
                attempt: attempt,
                name: "lint",
                status: "completed",
                conclusion: "failure"
            ),
            state: "readable",
            segment: GitHub.Segment(
                offset: 0,
                end: text.utf8.count,
                total: text.utf8.count,
                errorOffset: nil,
                text: text
            )
        )
    }

    @Test func anOldAttemptsLogCannotReplaceTheRerunOnScreen() throws {
        var model = GitHub.LogModel()
        let old = model.select(key(attempt: 1, job: 501))
        let rerun = model.select(key(attempt: 2, job: 502))
        let r4 = model.apply(rerun, .success(log(attempt: 2, job: 502, text: "attempt 2")))
        #expect(r4)
        let r5 = model.apply(old, .success(log(attempt: 1, job: 501, text: "attempt 1")))
        #expect(!r5)
        #expect(try model.state == .readable(#require(log(attempt: 2, job: 502, text: "attempt 2").segment)))
        #expect(model.job?.attempt == 2)
    }

    @Test func anAnswerAboutAnotherJobIsNotShown() {
        var model = GitHub.LogModel()
        let ticket = model.select(key(attempt: 2, job: 502))
        model.apply(ticket, .success(log(attempt: 1, job: 501, text: "x")))
        // said as an error, rather than shown or waited for forever.
        #expect(model.state == .failed("GitHub answered about another job or attempt"))
        #expect(model.job == nil)
    }

    @Test func aNewHeadInvalidatesTheSelection() {
        var model = GitHub.LogModel()
        let before = model.select(key(attempt: 1, job: 501, head: "h1"))
        _ = model.select(key(attempt: 1, job: 501, head: "h2"))
        let r7 = model.apply(before, .success(log(attempt: 1, job: 501, text: "x")))
        #expect(!r7)
    }
}

// MARK: through the client

/// Answers the client's requests from a table; a request can be held
/// until a test releases it.
final class StubProtocol: URLProtocol, @unchecked Sendable {
    nonisolated(unsafe) static var answer: (@Sendable (URLRequest) async -> (Int, Data)?)?

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let request = request
        Task {
            guard let answer = Self.answer, let (status, data) = await answer(request) else {
                client?.urlProtocol(self, didFailWithError: URLError(.networkConnectionLost))
                return
            }
            let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        }
    }

    override func stopLoading() {}
}

/// A gate a held answer waits on.
actor Gate {
    private var open = false
    private var waiters: [CheckedContinuation<Void, Never>] = []

    func wait() async {
        if open {
            return
        }
        await withCheckedContinuation { waiters.append($0) }
    }

    func release() {
        open = true
        waiters.forEach { $0.resume() }
        waiters = []
    }
}

private func stubClient() -> EvClient {
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [StubProtocol.self]
    return EvClient(endpoint: Endpoint(baseURL: server, token: ""), clientName: "test", configuration: config)
}

private func logJSON(attempt: Int, job: Int, text: String) -> Data {
    Data("""
    {"repository":"o/r","state":"readable","job":{"id":\(job),"run_id":9,"attempt":\(attempt),"name":"lint",
    "status":"completed","conclusion":"failure","outcome":"failed","steps":[],"failing_step":null},
    "segment":{"offset":0,"end":9,"total":9,"error_offset":null,"text":"\(text)"}}
    """.utf8)
}

@Suite(.serialized) struct GitHubClientTests {
    @Test func aHeldOldLogArrivesAfterTheRerunWasSelectedAndIsDropped() async throws {
        let gate = Gate()
        StubProtocol.answer = { request in
            let path = request.url!.path
            if path.hasSuffix("/jobs/501/log") {
                await gate.wait()
                return (200, logJSON(attempt: 1, job: 501, text: "attempt 1 log"))
            }
            if path.hasSuffix("/jobs/502/log") {
                return (200, logJSON(attempt: 2, job: 502, text: "attempt 2 log"))
            }
            return (404, Data())
        }
        let client = stubClient()
        var model = GitHub.LogModel()
        let first = GitHub.JobKey(server: server, repository: repo, headSha: "h", runId: 9, attempt: 1, jobId: 501)
        let rerun = GitHub.JobKey(server: server, repository: repo, headSha: "h", runId: 9, attempt: 2, jobId: 502)
        let oldTicket = model.select(first)
        let old = Task { try await client.githubLog(repo, job: 501) }
        let newTicket = model.select(rerun)
        let fresh = try await client.githubLog(repo, job: 502)
        let r8 = model.apply(newTicket, .success(fresh))
        #expect(r8)
        await gate.release()
        let late = try await old.value
        let r9 = model.apply(oldTicket, .success(late))
        #expect(!r9)
        guard case let .readable(segment) = model.state else {
            Issue.record("expected a readable log")
            return
        }
        #expect(segment.text == "attempt 2 log")
        #expect(model.job?.attempt == 2)
    }

    @Test func aLostReplyIsObservedUnderTheSameIdAfterARelaunch() async throws {
        let posts = Counter()
        StubProtocol.answer = { request in
            guard request.url!.path.hasSuffix("/operations") else { return (404, Data()) }
            let count = await posts.next()
            let body = request.httpBody ?? request.bodyStreamData()
            let sent = try? JSONSerialization.jsonObject(with: body) as? [String: Any]
            let id = sent?["id"] as? String ?? ""
            // the first reply is lost; the server already holds the write.
            if count == 1 {
                return nil
            }
            return (
                200,
                Data(
                    #"{"id":"\#(id)","phase":"applied","receipt":{"id":1},"reconciled":true}"#
                        .utf8
                )
            )
        }
        let client = stubClient()
        let shelf = GitHub.DraftShelf(url: FileManager.default.temporaryDirectory
            .appendingPathComponent("drafts-\(UUID().uuidString).json"))
        let target = GitHub.DraftTarget(server: server, repository: repo, purpose: "comment", kind: .issue, number: 7)
        var draft = GitHub.Draft(target: target, body: "hello")
        let operation = draft.send { id in
            var o = GitHub.Operation(id: id, kind: "comment.create")
            o.number = 7
            o.body = "hello"
            return o
        }
        try shelf.save([draft])
        do {
            _ = try await client.githubSubmit(repo, operation)
            Issue.record("the first reply should be lost")
        } catch {
            draft.failed(error, operation: operation.id)
        }
        #expect(draft.submission?.outcome == .pending)
        try shelf.save([draft])
        // relaunch: the shelf gives back the same write, sent again.
        var relaunched = try #require(shelf.load().first)
        let again = relaunched.send { _ in GitHub.Operation(kind: "never") }
        #expect(again.id == operation.id)
        let status = try await client.githubSubmit(repo, again)
        let r10 = relaunched.settle(status)
        #expect(r10)
        #expect(await posts.value == 2)
    }

    @Test func aRefusedLookupLeavesTheWriteUnknownUnderItsId() async throws {
        let lookups = Counter()
        StubProtocol.answer = { request in
            guard request.httpMethod == "GET", request.url!.path.contains("/github/operations/") else {
                return (404, Data())
            }
            // the status of the write is withheld, then not found: neither
            // says GitHub refused the write.
            return await lookups.next() == 1
                ? (
                    403,
                    Data(#"{"error":"o/r is not a repository this server is configured for","code":"forbidden"}"#.utf8)
                )
                : (404, Data(#"{"error":"no such operation","code":"not_found"}"#.utf8))
        }
        let client = stubClient()
        let target = GitHub.DraftTarget(server: server, repository: repo, purpose: "comment", kind: .issue, number: 7)
        var draft = GitHub.Draft(target: target, body: "x")
        let first = draft.send { GitHub.Operation(id: $0, kind: "comment.create") }
        draft.settle(GitHub.OperationStatus(
            id: first.id, phase: "unknown", error: GitHub.Failure(code: "unknown", message: "lost")
        ))
        for _ in 0 ..< 2 {
            do {
                _ = try await client.githubOperation(first.id)
                Issue.record("the lookup should fail")
            } catch {
                draft.failed(error, operation: first.id)
            }
            #expect(draft.isUnknown, "a failed lookup is no verdict on the write")
            #expect(draft.submission?.operation.id == first.id)
        }
        let resent = draft.send { GitHub.Operation(id: $0, kind: "comment.create") }
        #expect(resent.id == first.id, "Send still observes; only Send as New makes a new id")
        // a matching rejected status does settle it, and frees a new write.
        draft.settle(GitHub.OperationStatus(
            id: first.id, phase: "rejected", error: GitHub.Failure(code: "forbidden", message: "refused")
        ))
        #expect(draft.submission?.outcome == .rejected("refused"))
        let anew = draft.send { GitHub.Operation(id: $0, kind: "comment.create") }
        #expect(anew.id != first.id)
    }
}

actor Counter {
    private(set) var value = 0
    func next() -> Int {
        value += 1
        return value
    }
}

private extension URLRequest {
    /// URLSession hands a protocol the body as a stream.
    func bodyStreamData() -> Data {
        guard let stream = httpBodyStream else { return Data() }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while stream.hasBytesAvailable {
            let n = stream.read(&buffer, maxLength: buffer.count)
            if n <= 0 {
                break
            }
            data.append(buffer, count: n)
        }
        return data
    }
}

struct PullInputTests {
    @Test func aPastedAddressSelectsThePullRequest() throws {
        let pull = try #require(EvClient.Repository.pull("github.com/cirocosta/ev/pull/123/files"))
        #expect(pull.pullRequest == "https://github.com/cirocosta/ev/pull/123")
        #expect(pull.label == "cirocosta/ev#123")
        #expect(pull.input == ["name": "pr-123", "pull_request": "https://github.com/cirocosta/ev/pull/123"])
        #expect(EvClient.Repository.pull("https://github.com/cirocosta/ev") == nil)
        // an ordinary repository still sends its branch.
        let plain = EvClient.Repository(url: "https://github.com/cirocosta/ev", branch: "main")
        #expect(plain.input == ["name": "ev", "repository": "https://github.com/cirocosta/ev", "branch": "main"])
    }
}

/// Regressions from the independent review of the protocols.
struct ReviewTests {
    let target = GitHub.DraftTarget(server: server, repository: repo, purpose: "comment", kind: .issue, number: 7)

    @Test func aFailureAboutAnAbandonedWriteLeavesTheNewOneAlone() {
        var draft = GitHub.Draft(target: target, body: "x")
        let first = draft.send { GitHub.Operation(id: $0, kind: "comment.create") }
        draft.settle(GitHub.OperationStatus(
            id: first.id, phase: "unknown", error: GitHub.Failure(code: "unknown", message: "lost")
        ))
        draft.abandon()
        let second = draft.send { GitHub.Operation(id: $0, kind: "comment.create") }
        // the slow "check again" for the first write fails with a refusal.
        draft.failed(EvError(status: 404, code: "not_found", message: "no such operation"), operation: first.id)
        #expect(draft.submission?.operation.id == second.id)
        #expect(draft.submission?.outcome == .pending, "the new write may still be applied")
    }

    @Test func aLogOfAnAttemptNotKnownYetIsShownWithItsAttempt() {
        var model = GitHub.LogModel()
        let unknown = GitHub.JobKey(server: server, repository: repo, headSha: "h", runId: 9, attempt: 0, jobId: 502)
        let ticket = model.select(unknown)
        let log = GitHub.Log(
            job: GitHub.Job(id: 502, runId: 9, attempt: 2, name: "lint", status: "completed", conclusion: "failure"),
            state: "readable",
            segment: GitHub.Segment(offset: 0, end: 1, total: 1, errorOffset: nil, text: "x")
        )
        let applied = model.apply(ticket, .success(log))
        #expect(applied)
        #expect(model.job?.attempt == 2, "not left loading forever")
    }
}
