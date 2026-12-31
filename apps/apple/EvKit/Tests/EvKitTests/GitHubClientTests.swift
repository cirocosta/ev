@testable import EvKit
import Foundation
import Testing

private let server = URL(string: "http://127.0.0.1:7448")!
private let repo = GitHub.Repository(owner: "o", name: "r")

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
    @Test func conversationKeepsTheReviewedCommitAcrossAHeadChange() async throws {
        let reviewed = String(repeating: "1", count: 40)
        let current = String(repeating: "2", count: 40)
        StubProtocol.answer = { _ in
            (200, Data("""
            {"repository":"o/r","viewer":{"login":"r","permission":"write"},
             "item":{"id":3,"number":3,"kind":"pull","state":"open","title":"Sample"},
             "comments":[],"complete":true,"head_sha":"\(current)",
             "reviews":[{"id":1,"state":"APPROVED","commit_id":"\(reviewed)","body":"Review text"},
                        {"id":2,"state":"COMMENTED","body":"Plain text"},
                        {"id":3,"state":"COMMENTED","commit_id":null,"body":""}]}
            """.utf8))
        }
        let detail = try await stubClient().githubDetail(repo, kind: .pull, number: 3)
        #expect(detail.headSha == current)
        #expect(detail.reviews?.map(\.commitId) == [reviewed, nil, nil])
        #expect(detail.reviews?.map(\.body) == ["Review text", "Plain text", ""])
    }

    @Test func formalReviewOwnerReportsThreeDispositionsAndRecoversUnknown() async throws {
        let sha = String(repeating: "1", count: 40)
        for (event, state) in [
            ("COMMENT", "COMMENTED"),
            ("APPROVE", "APPROVED"),
            ("REQUEST_CHANGES", "CHANGES_REQUESTED"),
        ] {
            var operation = GitHub.Operation(kind: "review.create")
            operation.event = event
            operation.commitId = sha
            operation.number = 3
            operation.reviewLogin = "reviewer"
            operation.body = event == "APPROVE" ? "" : "Summary"
            let id = operation.id
            StubProtocol.answer = { request in
                Self.formalReviewResponse(to: request, id: id, event: event, state: state, sha: sha)
            }
            let client = stubClient()
            let target = GitHub.DraftTarget(
                server: server,
                repository: repo,
                purpose: "review",
                kind: .pull,
                number: 3,
                account: "reviewer"
            )
            let alternate = GitHub.DraftTarget(
                server: server, repository: .init(owner: "O", name: "R"), purpose: "review",
                kind: .pull, number: 3, account: "reviewer"
            )
            #expect(target == alternate)
            var draft = GitHub.Draft(target: alternate)
            _ = draft.send { _ in operation }
            let first = try await client.githubSubmit(repo, operation)
            if event == "APPROVE" {
                let cleared = draft.settle(first)
                #expect(!cleared)
                #expect(draft.isUnknown)
                let recovered = try await client.githubOperation(id)
                let recoveredCleared = draft.settle(recovered)
                #expect(recoveredCleared)
            } else {
                let cleared = draft.settle(first)
                #expect(cleared)
            }
        }
    }

    private static func formalReviewResponse(
        to request: URLRequest, id: String, event: String, state: String, sha: String
    ) -> (Int, Data) {
        if request.httpMethod == "POST" {
            #expect(request.url?.path == "/v1/github/repos/o/r/operations")
            if event == "APPROVE" {
                return (200, Data("""
                {"id":"\(id)","phase":"unknown"}
                """.utf8))
            }
        } else {
            #expect(request.httpMethod == "GET")
            #expect(request.url?.path == "/v1/github/operations/\(id)")
        }
        return (200, Data("""
        {"id":"\(id)","phase":"applied","receipt":{"id":17,"number":3,"repository":"O/R",
        "user_id":42,"commit_id":"\(sha)","state":"\(state)"}}
        """.utf8))
    }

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

    @Test func imageUploadSendsRawBytesToTheSelectedRepository() async throws {
        let image = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A])
        let asset = "https://github.com/user-attachments/assets/f7b13ee6-f1ad-40de-b73e-b97c407f08ee"
        let repository = repo
        StubProtocol.answer = { request in
            #expect(request.httpMethod == "POST")
            #expect(request.url?.path == "/v1/github/repos/\(repository.fullName)/images")
            #expect(request.value(forHTTPHeaderField: "Content-Type") == "application/octet-stream")
            #expect((request.httpBody ?? request.bodyStreamData()) == image)
            return (200, Data(#"{"url":"\#(asset)"}"#.utf8))
        }
        let uploaded = try await stubClient().githubUploadImage(repository, bytes: image)
        #expect(uploaded.url.absoluteString == asset)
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

extension URLRequest {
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
