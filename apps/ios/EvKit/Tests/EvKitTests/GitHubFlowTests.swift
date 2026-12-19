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

    @Test(arguments: [GitHub.Kind.issue, .pull])
    func aMetadataOnlyFirstPageUpdateKeepsTheCurrentPosition(_ kind: GitHub.Kind) {
        var model = GitHub.ListModel()
        let query = kind == .issue ? issues : pulls
        let ticket = model.open(query)
        let cached = page([1, 2, 3], kind: kind)
        model.seed(cached, for: ticket)

        var fresh = cached
        fresh.items[1].comments = 1
        model.apply(ticket, .success(fresh), visible: [2, 3])

        #expect(model.rows == fresh.items)
        #expect(model.anchor == nil)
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

    @Test(arguments: [GitHub.Kind.issue, .pull]) func openingJoinsPrefetchAndRefreshDenialClearsThePairingsCache(
        _ kind: GitHub.Kind
    ) async throws {
        let query = GitHub.ListQuery(server: server, repository: repo, kind: kind, state: "open")
        let body = #"{"repository":"o/r","kind":"\#(kind.rawValue)","state":"open","page":1,"next":null,"items":[]}"#
        let client = ServerStub.client { count, _ in
            if count == 0 {
                return ServerStub.Answer(body: Data(body.utf8))
            }
            return ServerStub.Answer(status: 401, body: Data())
        }
        var model = GitHub.ListModel()
        let ticket = model.open(query)
        async let prefetched: Void = client.prefetchGitHubOpen(query)
        let response = await client.githubList(for: ticket)
        await prefetched
        try model.apply(ticket, #require(response))
        #expect(ServerStub.requests(of: client).count == 1)
        #expect(await client.savedGitHubOpen(query) != nil)
        let next = model.refresh()
        let refresh = try #require(next)
        _ = await client.githubList(for: refresh)
        #expect(ServerStub.requests(of: client).count == 2)
        #expect(await client.savedGitHubOpen(query) == nil)
    }

    @Test func pullCacheFenceDiscardsSavedPageWithoutEvictingIssues() async {
        let pull = GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "open")
        let issue = GitHub.ListQuery(server: server, repository: repo, kind: .issue, state: "open")
        let client = ServerStub.client { index, _ in
            let kind = index == 1 ? "issue" : "pull"
            let body = #"{"repository":"o/r","kind":"\#(kind)","state":"open","page":1,"next":null,"items":[]}"#
            return ServerStub.Answer(body: Data(body.utf8))
        }
        await client.prefetchGitHubOpen(pull)
        await client.prefetchGitHubOpen(issue)
        #expect(await client.savedGitHubOpen(pull) != nil)
        #expect(await client.savedGitHubOpen(issue) != nil)

        await client.forgetGitHubOpenPulls(repo)

        #expect(await client.savedGitHubOpen(pull) == nil)
        #expect(await client.savedGitHubOpen(issue) != nil)
        await client.prefetchGitHubOpen(pull)
        #expect(ServerStub.requests(of: client).count == 3)
        #expect(await client.savedGitHubOpen(pull) != nil)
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
    private let photo = URL(string: "https://github.com/user-attachments/assets/fixture")!

    private func comment(_ id: String, _ body: String) -> GitHub.Operation {
        var operation = GitHub.Operation(id: id, kind: "comment.create")
        operation.number = 7
        operation.body = body
        return operation
    }

    @Test func pullLabelsSurviveADraftRelaunchAndCanBeCleared() throws {
        let target = GitHub.DraftTarget(server: server, repository: repo, purpose: "new-pull", kind: .pull)
        var draft = GitHub.Draft(target: target, title: "A draft", body: "Details")
        let saved = try JSONEncoder().encode(draft)
        draft = try JSONDecoder().decode(GitHub.Draft.self, from: saved)
        #expect(draft.pullLabels == nil)
        draft.editPull(labels: ["review", "area:ios"])
        draft.editPull(labels: ["area:ios", "review"])
        #expect(draft.revision == 1)

        let selected = try JSONEncoder().encode(draft)
        var reopened = try JSONDecoder().decode(GitHub.Draft.self, from: selected)
        #expect(reopened.pullLabels == ["area:ios", "review"])
        reopened.editPull(labels: [])
        #expect(reopened.pullLabels == nil)
        #expect(reopened.title == "A draft" && reopened.body == "Details")
        #expect(reopened.revision == 2)
    }

    @Test func partialPullLabelsKeepTheCreatedNumberAcrossRelaunch() throws {
        let target = GitHub.DraftTarget(server: server, repository: repo, purpose: "new-pull", kind: .pull)
        var draft = GitHub.Draft(target: target, title: "Labeled change")
        draft.editPull(labels: ["area:ios"])
        let create = draft.send { id in
            var operation = GitHub.Operation(id: id, kind: "pull.create")
            operation.labels = draftLabels
            return operation
        }
        #expect(create.requiresLabelSelection)
        let queued = try pullStatus(create.id, phase: "queued")
        let clearedByQueued = draft.settle(queued)
        #expect(!clearedByQueued)
        #expect(draft.submission?.operation.id == create.id)
        #expect(draft.createdPull == nil)

        let clearedByUnknown = try draft.settle(pullStatus(create.id, phase: "unknown"))
        #expect(!clearedByUnknown)
        #expect(draft.createdPull?.number == 81)
        let encoded = try JSONEncoder().encode(draft)
        draft = try JSONDecoder().decode(GitHub.Draft.self, from: encoded)
        #expect(draft.createdPull?.number == 81)
        #expect(draft.pullLabels == draftLabels)
        #expect(draft.submission == nil)

        let repair = draft.send { id in
            var operation = GitHub.Operation(id: id, kind: "pull.labels.add")
            operation.number = 81
            operation.add = draftLabels
            return operation
        }
        #expect(repair.id != create.id)
        let clearedByOriginal = draft.settle(queued)
        #expect(!clearedByOriginal)
        #expect(draft.submission?.operation == repair)
        let clearedByRepair = try draft.settle(pullStatus(repair.id, phase: "applied"))
        #expect(clearedByRepair)
        #expect(draft.createdPull?.number == 81)
    }

    private let draftLabels = ["area:ios"]

    private func pullStatus(_ id: String, phase: String) throws -> GitHub.OperationStatus {
        try GitHub.decoder.decode(GitHub.OperationStatus.self, from: Data("""
        {
          "id": "\(id)",
          "phase": "applied",
          "receipt": {
            "number": 81,
            "label_steps": [{"action":"add","names":["area:ios"],"phase":"\(phase)","error":null}]
          }
        }
        """.utf8))
    }

    @Test func nativePhotosKeepThePreviousClientBodyAndAuthoredMarkdown() throws {
        let imageLink = "![Photo](<\(photo.absoluteString)>)"
        let authored = "Typed link \(imageLink)\n\r"
        var draft = GitHub.Draft(target: target, body: authored)
        #expect(draft.photoContent.text == authored)
        #expect(draft.photoContent.photos.isEmpty)
        draft.attachPhoto(photo)
        let saved = try JSONEncoder().encode(draft)
        var object = try #require(JSONSerialization.jsonObject(with: saved) as? [String: Any])
        #expect(object.removeValue(forKey: "attachedPhotos") != nil)
        let previousClient = try JSONDecoder().decode(
            GitHub.Draft.self, from: JSONSerialization.data(withJSONObject: object)
        )
        #expect(Array(previousClient.body.utf8) == Array((authored + "\n\n" + imageLink).utf8))
        #expect(previousClient.photoContent.photos.isEmpty)
        var reopened = try JSONDecoder().decode(GitHub.Draft.self, from: saved)
        #expect(Array(reopened.photoContent.text.utf8) == Array(authored.utf8))
        #expect(reopened.photoContent.photos == draft.photoContent.photos)
        reopened.editText("Revised")
        #expect(reopened.body == "Revised\n\n" + imageLink)
    }

    /// Several photos are told apart by their alt text, in the order
    /// they were added; a lone photo stays "Photo". A body written before
    /// the numbers, with every photo "Photo", still owns its photos.
    @Test func severalPhotosAreNumberedInTheirAltText() throws {
        let second = try #require(URL(string: "https://github.com/user-attachments/assets/second"))
        var draft = GitHub.Draft(target: target, body: "Look")
        draft.attachPhoto(photo)
        #expect(draft.body == "Look\n\n![Photo](<\(photo.absoluteString)>)")
        draft.attachPhoto(second)
        #expect(draft.body == "Look\n\n![Photo 1](<\(photo.absoluteString)>)\n\n![Photo 2](<\(second.absoluteString)>)")
        let owned = draft.photoContent.photos
        #expect(owned.map(\.url) == [photo, second] && draft.photoContent.text == "Look")

        var older = draft
        older.body = "Look\n\n![Photo](<\(photo.absoluteString)>)\n\n![Photo](<\(second.absoluteString)>)"
        #expect(older.photoContent.photos == owned && older.photoContent.text == "Look")

        try draft.removePhoto(id: #require(owned.first).id)
        #expect(draft.body == "Look\n\n![Photo](<\(second.absoluteString)>)")
    }

    @Test func changedMarkdownStopsOwningTheNativePhotos() {
        var draft = GitHub.Draft(target: target)
        draft.attachPhoto(photo)
        draft.body = "An older editor moved the photo\n" + draft.body
        let edited = draft.body
        #expect(draft.photoContent.text == edited)
        #expect(draft.photoContent.photos.isEmpty)
        draft.editText("My words")
        #expect(draft.body == "My words")
    }

    @Test func aPhotoRemovalKeepsTheOriginalSubmissionAndTheNewRevision() throws {
        var draft = GitHub.Draft(target: target)
        draft.attachPhoto(photo)
        draft.attachPhoto(photo)
        let owned = draft.photoContent.photos
        #expect(Set(owned.map(\.id)).count == 2)
        #expect(draft.photoContent.text.isEmpty)
        let original = draft.body
        let sent = draft.send { comment($0, original) }
        try draft.removePhoto(id: #require(owned.first).id)
        #expect(draft.revision == 3)
        #expect(draft.photoContent.photos == Array(owned.dropFirst()))
        let retryBody = draft.body
        let retried = draft.send { comment($0, retryBody) }
        #expect(retried == sent)
        #expect(retried.body == original)
        let cleared = draft.settle(GitHub.OperationStatus(id: sent.id, phase: "applied"))
        #expect(!cleared)
        #expect(draft.body == "![Photo](<\(photo.absoluteString)>)")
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

    @Test func earlierPageRetainsTheVisibleAnchorAndRejectsAnUnanchoredReply() throws {
        var model = GitHub.LogModel()
        _ = model.select(key(attempt: 1, job: 501))
        let earlierRequest = model.page(4, earlier: true)
        let earlier = try #require(earlierRequest)
        #expect(earlier.offset == nil)
        #expect(earlier.before == 4)
        model.apply(earlier, .success(log(attempt: 1, job: 501, text: "gap")))
        #expect(model.state == .failed("GitHub did not return the requested earlier log window"))

        let againRequest = model.retry(for: earlier.key)

        let again = try #require(againRequest)
        #expect(again.generation > earlier.generation)
        let matching = log(attempt: 1, job: 501, text: "plan")
        model.apply(again, .success(matching))
        #expect(try model.state == .readable(#require(matching.segment)))
        let laterRequest = model.page(4)
        let later = try #require(laterRequest)
        #expect(later.offset == 4)
        #expect(later.before == nil)
    }

    @Test func retryKeepsTheFailedWindowAndFencesOldReplies() throws {
        let current = key(attempt: 1, job: 501)
        let moved = key(attempt: 2, job: 502)
        let paths: [Bool?] = [nil, false, true]
        for earlier in paths {
            var model = GitHub.LogModel()
            let initial = model.select(current)
            let ticket: GitHub.LogTicket
            if let earlier {
                let retryRequest = model.page(4, earlier: earlier)
                ticket = try #require(retryRequest)
            } else {
                ticket = initial
            }
            var failed = log(attempt: 1, job: 501, text: "")
            failed.state = "error"
            let failedApplied = model.apply(ticket, .success(failed))
            #expect(failedApplied)
            #expect(model.retry(for: moved) == nil)
            let retryRequest = model.retry(for: current)
            let retry = try #require(retryRequest)
            #expect(retry.key == ticket.key)
            #expect(retry.offset == ticket.offset)
            #expect(ticket.loadsAnnotations == (earlier == nil))
            #expect(retry.loadsAnnotations == ticket.loadsAnnotations)
            #expect(retry.before == ticket.before)
            #expect(retry.generation > ticket.generation)
            #expect(model.state == .loading)
            let staleApplied = model.apply(ticket, .success(failed))
            #expect(!staleApplied)
            _ = model.select(moved)
            let retryApplied = model.apply(retry, .success(failed))
            #expect(!retryApplied)
        }
    }

    @Test func invalidPageBoundsAreNotDisplayed() throws {
        let current = key(attempt: 1, job: 501)
        var model = GitHub.LogModel()
        _ = model.select(current)
        let beforeRequest = model.page(4, earlier: true)
        let before = try #require(beforeRequest)
        var empty = log(attempt: 1, job: 501, text: "")
        empty.segment = GitHub.Segment(offset: 4, end: 4, total: 8, errorOffset: nil, text: "")
        let emptyApplied = model.apply(before, .success(empty))
        #expect(emptyApplied)
        #expect(model.state == .failed("GitHub did not return the requested earlier log window"))
        let offsetRequest = model.page(4)
        let offset = try #require(offsetRequest)
        let offsetApplied = model.apply(offset, .success(log(attempt: 1, job: 501, text: "offset zero")))
        #expect(offsetApplied)
        #expect(model.state == .failed("GitHub did not return the requested later log window"))
    }

    private let current = GitHub.JobKey(server: server, repository: repo, headSha: "h1", runId: 9, attempt: 1, jobId: 501)

    private func window(_ offset: Int, _ end: Int, attempt: Int = 1) -> GitHub.Log {
        var answer = log(attempt: attempt, job: 501, text: "")
        answer.segment = GitHub.Segment(offset: offset, end: end, total: 120_000, errorOffset: 55_000, text: "fixture")
        return answer
    }

    @Test func laterRetracesTheErrorCenteredWindowUsingTheDefaultRecipe() throws {
        // 120000 ASCII bytes, newlines at 29999 and 44999, ##[error] at 55000.
        // An explicit offset of 30000 snaps the right edge back to 45000.
        var model = GitHub.LogModel()
        let initial = model.select(current)
        let centered = window(30_000, 79_152)
        model.apply(initial, .success(centered))
        let earlierRequest = model.page(30_000, earlier: true)
        let earlier = try #require(earlierRequest)
        #expect(earlier.before == 30_000)
        model.apply(earlier, .success(window(0, 30_000)))

        let laterRequest = model.page(30_000)

        let later = try #require(laterRequest)
        #expect(later.offset == nil)
        #expect(later.before == nil)
        #expect(!later.loadsAnnotations)
        let answer = later.offset == nil ? centered : window(30_000, 45_000)
        model.apply(later, .success(answer))
        #expect(try model.state == .readable(#require(centered.segment)))
    }

    @Test func retracingSeveralWindowsReusesTheRecipesInBothDirections() throws {
        var model = GitHub.LogModel()
        let initial = model.select(current)
        model.apply(initial, .success(window(60, 80)))
        let aRequest = model.page(60, earlier: true)
        let a = try #require(aRequest)
        model.apply(a, .success(window(40, 60)))
        let bRequest = model.page(40, earlier: true)
        let b = try #require(bRequest)
        model.apply(b, .success(window(20, 40)))
        let cRequest = model.page(20, earlier: true)
        let c = try #require(cRequest)
        model.apply(c, .success(window(0, 20)))

        let retrace = [(20, b, window(20, 40)), (40, a, window(40, 60)), (60, initial, window(60, 80))]
        for (edge, original, answer) in retrace {
            let ticketRequest = model.page(edge)
            let ticket = try #require(ticketRequest)
            #expect(ticket.offset == original.offset)
            #expect(ticket.before == original.before)
            model.apply(ticket, .success(answer))
            #expect(try model.state == .readable(#require(answer.segment)))
        }
        let dRequest = model.page(80)
        let d = try #require(dRequest)
        #expect(d.offset == 80)
        model.apply(d, .success(window(80, 100)))
        let eRequest = model.page(100)
        let e = try #require(eRequest)
        #expect(e.offset == 100)
        model.apply(e, .success(window(100, 120)))
        for (edge, original, answer) in [(100, d, window(80, 100)), (80, initial, window(60, 80))] {
            let ticketRequest = model.page(edge, earlier: true)
            let ticket = try #require(ticketRequest)
            #expect(ticket.offset == original.offset)
            #expect(ticket.before == original.before)
            model.apply(ticket, .success(answer))
            #expect(try model.state == .readable(#require(answer.segment)))
        }
    }

    @Test func logHistoryEvictsTheOppositeEdgeWhenItReachesItsBound() throws {
        var model = GitHub.LogModel()
        let initial = model.select(current)
        model.apply(initial, .success(window(0, 1)))
        for edge in 1 ... 1024 {
            let request = model.page(edge)
            model.apply(try #require(request), .success(window(edge, edge + 1)))
        }

        // The recent recipes are still exact, but the original default
        // window has been evicted and now uses ordinary adjacent paging.
        for edge in stride(from: 1024, through: 2, by: -1) {
            let request = model.page(edge, earlier: true)
            let ticket = try #require(request)
            #expect(ticket.offset == edge - 1)
            model.apply(ticket, .success(window(edge - 1, edge)))
        }
        let evicted = model.page(1, earlier: true)
        #expect(evicted?.before == 1)
    }

    @Test func retraceRejectsEitherWrongEdgeAndRetriesTheSameRecipe() throws {
        var model = GitHub.LogModel()
        let initial = model.select(current)
        model.apply(initial, .success(window(30_000, 79_152)))
        let earlierRequest = model.page(30_000, earlier: true)
        let earlier = try #require(earlierRequest)
        model.apply(earlier, .success(window(0, 30_000)))
        let laterRequest = model.page(30_000)
        var ticket = try #require(laterRequest)
        for reply in [window(30_000, 45_000), window(45_000, 79_152)] {
            let stale = ticket
            model.apply(ticket, .success(reply))
            #expect(model.state == .failed("GitHub did not return the requested visited log window"))
            let retryRequest = model.retry(for: current)
            ticket = try #require(retryRequest)
            #expect(ticket.generation > stale.generation)
            #expect(ticket.offset == initial.offset)
            #expect(ticket.before == initial.before)
            #expect(!ticket.loadsAnnotations)
            let staleApplied = model.apply(stale, .success(window(30_000, 79_152)))
            #expect(!staleApplied)
        }
        let centered = window(30_000, 79_152)
        model.apply(ticket, .success(centered))
        #expect(try model.state == .readable(#require(centered.segment)))
    }

    @Test func aSelectionSwitchDropsAnInFlightRetraceAndItsHistory() throws {
        var model = GitHub.LogModel()
        let initial = model.select(current)
        model.apply(initial, .success(window(30_000, 79_152)))
        let earlierRequest = model.page(30_000, earlier: true)
        let earlier = try #require(earlierRequest)
        model.apply(earlier, .success(window(0, 30_000)))
        let staleRequest = model.page(30_000)
        let stale = try #require(staleRequest)
        #expect(stale.offset == nil)
        let rerun = model.select(key(attempt: 2, job: 501))
        model.apply(rerun, .success(window(0, 30_000, attempt: 2)))
        let staleApplied = model.apply(stale, .success(window(30_000, 79_152)))
        #expect(!staleApplied)
        let laterRequest = model.page(30_000)
        let later = try #require(laterRequest)
        #expect(later.offset == 30_000)
        #expect(later.before == nil)
        let back = model.select(current)
        model.apply(back, .success(window(0, 30_000)))
        let staleAppliedAfterReselect = model.apply(stale, .success(window(30_000, 79_152)))
        #expect(!staleAppliedAfterReselect)
        #expect(model.page(30_000)?.offset == 30_000)
    }

    @Test func resolvedAttemptFencesRetracingEvenWhenSelectionStartedUnknown() throws {
        let unknown = key(attempt: 0, job: 501)
        var model = GitHub.LogModel()
        let initial = model.select(unknown)
        model.apply(initial, .success(window(30_000, 79_152)))
        let earlierRequest = model.page(30_000, earlier: true)
        model.apply(try #require(earlierRequest), .success(window(0, 30_000)))
        let laterRequest = model.page(30_000)
        let later = try #require(laterRequest)
        model.apply(later, .success(window(30_000, 79_152, attempt: 2)))
        #expect(model.state == .failed("GitHub answered about another job or attempt"))

        let retryRequest = model.retry(for: unknown)
        let centered = window(30_000, 79_152)
        model.apply(try #require(retryRequest), .success(centered))
        #expect(try model.state == .readable(#require(centered.segment)))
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
        Task { @Sendable [self, request] in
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

actor Counter {
    private(set) var value = 0
    func next() -> Int {
        value += 1
        return value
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
