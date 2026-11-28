@testable import ev
import EvKit
import Foundation
import Testing

struct GitHubDiscussionTests {
    private let page = GitHubDescription.Owner(
        client: UUID(), repository: .init(owner: "acme", name: "checkout"),
        kind: .pull, number: 42, page: nil
    )

    private func disclosure(_ text: String, summary: String = "Logs") -> String {
        "<details>\n<summary>\(summary)</summary>\n\n\(text)\n\n</details>"
    }

    private func detail(comments: [(Int, String)], reviews: [(Int, String)] = []) throws -> GitHub.Detail {
        let data = try JSONSerialization.data(withJSONObject: [
            "repository": "acme/checkout", "viewer": ["login": "ana", "permission": "write"],
            "item": ["id": 42, "number": 42, "kind": "pull", "state": "open", "title": "Checkout"],
            "comments": comments.map { ["id": $0.0, "body": $0.1] },
            "reviews": reviews.map { ["id": $0.0, "body": $0.1] },
            "complete": true,
        ] as [String: Any])
        return try JSONDecoder().decode(GitHub.Detail.self, from: data)
    }

    /// Shows a read and lets its discovery finish, as the page's task does.
    private func settle(_ model: inout GitHubDiscussion, _ detail: GitHub.Detail) async {
        model.show(detail, page: page)
        guard let discovery = model.discovery else { return }
        let found = await GitHubDiscussion.discover(discovery.candidates)
        model.adopt(found, for: discovery)
    }

    private func text(of model: GitHubDiscussion, _ body: GitHubDiscussion.Body) -> [String] {
        model.rows(for: body, page: page)?.compactMap { row in
            if case let .markdown(.paragraph(text)) = row.markdown.block {
                text
            } else {
                nil
            }
        } ?? []
    }

    @Test func discoveryOnlyParsesDisclosureCandidates() async throws {
        let source = "<DETAILS>\n<summary>Logs</summary>\n\nCandidate\n\n</DETAILS>"
        let ordinary = (1 ... 400)
            .map { ($0, $0.isMultiple(of: 2) ? "Short comment \($0)" : "**Note** \($0)\n\n- Item") }
        var model = GitHubDiscussion()
        try model.show(detail(comments: ordinary + [(401, source)]), page: page)
        let discovery = try #require(model.discovery)
        let found = await GitHubDiscussion.discover(discovery.candidates) { candidate in
            #expect(candidate == source, "Ordinary bodies must not reach the root parser")
            return GitHubDescription.rootRows(candidate)
        }
        #expect(found.count == 401)
        #expect(found.compactMap { $0.value == nil ? nil : $0.key } == [.comment(401)])
    }

    /// A cold read shows every ordinary comment and its Jump target while
    /// discovery is held, then splits only the disclosure body in place.
    @Test func ordinaryRowsShowBeforeDiscovery() async throws {
        let first = try detail(comments: [(38, "plain"), (39, disclosure("old"))], reviews: [(38, "review")])
        var model = GitHubDiscussion()
        model.show(first, page: page)
        let headers: [GitHubDiscussion.Cell.Key] = [
            .init(body: .comment(38), path: nil),
            .init(body: .comment(39), path: nil),
        ]
        #expect(model.commentCells.map(\.id) == headers)
        #expect(model.reviewCells.map(\.id) == [.init(body: .review(38), path: nil)])
        #expect(model.work == nil)
        let held = try #require(model.discovery)

        // a newer read lands while the first scan is still held.
        let second = try detail(comments: [(38, "plain"), (39, disclosure("new"))], reviews: [(38, "review")])
        model.show(second, page: page)
        let current = try #require(model.discovery)
        let late = await model.adopt(GitHubDiscussion.discover(held.candidates), for: held)
        #expect(!late, "A scan of an older read must not install")
        #expect(model.rows(for: .comment(39), page: page) == nil)

        let adopted = await model.adopt(GitHubDiscussion.discover(current.candidates), for: current)
        #expect(adopted)
        // the headers keep their order and identities; children follow 39.
        #expect(model.commentCells.filter { $0.id.path == nil }.map(\.id) == headers)
        #expect(model.commentCells.map(\.id.body) == [.comment(38), .comment(39), .comment(39)])
        guard case let .header(.comment(39), split) = model.commentCells[1] else {
            Issue.record("Expected comment 39's header")
            return
        }
        #expect(model.comment(39)?.body == disclosure("new"))
        #expect(split)
    }

    /// Long closed sections cost one root parse each and no preparation.
    @Test func coldLoadPreparesNothingBeforeExpansion() async throws {
        let long = (1 ... 200).map { "Paragraph \($0) of a long log." }.joined(separator: "\n\n")
        let comments = (1 ... 40).map { ($0, disclosure(long, summary: "Section \($0)")) }
        let parses = Counter()
        var model = GitHubDiscussion()
        try model.show(detail(comments: comments), page: page)
        let discovery = try #require(model.discovery)
        let found = await GitHubDiscussion.discover(discovery.candidates) { source in
            parses.add()
            return GitHubDescription.rootRows(source)
        }
        model.adopt(found, for: discovery)
        #expect(parses.value == 40)
        #expect(model.work == nil, "Closed sections must not be prepared")
        #expect(model.commentCells.count == 80)

        // an unchanged refresh rescans nothing.
        try model.show(detail(comments: comments), page: page)
        #expect(model.discovery == nil)
        #expect(model.commentCells.count == 80)
    }

    /// Two comments and a review share a summary. Holding A's preparation,
    /// opening B, then reordering and editing A must not cross records.
    @Test func equalSummariesStayWithTheirRecords() async throws {
        let a = disclosure("Comment A text", summary: "Verification")
        let b = disclosure("Comment B text", summary: "Verification")
        let r = disclosure("Review text", summary: "Verification")
        var model = GitHubDiscussion()
        try await settle(&model, detail(comments: [(38, a), (39, b)], reviews: [(38, r)]))
        let path = try #require(model.rows(for: .comment(38), page: page)?.first?.id)
        #expect(model.rows(for: .comment(39), page: page)?.first?.id == path, "Same summary, same local path")
        #expect(model.rows(for: .review(38), page: page)?.first?.id == path)

        model.toggle(path, body: .comment(38), page: page)
        let heldA = try #require(model.work)
        #expect(heldA.body == .comment(38))
        model.toggle(path, body: .comment(39), page: page)
        let workB = try #require(model.work)
        #expect(workB.body == .comment(39), "An explicit tap goes ahead of held work")
        let result1 = model.install(GitHubDescription.rootRows("Comment B text"), for: workB)
        #expect(result1)

        // refresh reorders the discussion and edits A while A is held.
        let edited = disclosure("Comment A edited", summary: "Verification")
        try await settle(&model, detail(comments: [(39, b), (38, edited)], reviews: [(38, r)]))
        let staleA = model.install(GitHubDescription.rootRows("Comment A text"), for: heldA)
        #expect(!staleA, "A's old result must not install after the edit")
        let freshA = try #require(model.work)
        #expect(freshA.body == .comment(38))
        #expect(freshA.request.source.contains("Comment A edited"))
        let result2 = model.install(GitHubDescription.rootRows("Comment A edited"), for: freshA)
        #expect(result2)

        #expect(text(of: model, .comment(38)) == ["Comment A edited"])
        #expect(text(of: model, .comment(39)) == ["Comment B text"])
        #expect(text(of: model, .review(38)).isEmpty)
        #expect(model.rows(for: .review(38), page: page)?.first?.expanded == false)
        let headers = model.commentCells.filter { $0.id.path == nil }.map(\.id.body)
        #expect(headers == [.comment(39), .comment(38)])
        #expect(model.reviewCells.first?.id == .init(body: .review(38), path: nil))
    }

    /// A tap on a short B while a long A is preparing starts B at once; A
    /// is requeued and fills afterwards if it is still open.
    @Test func explicitTapPreemptsAndRequeues() async throws {
        var model = GitHubDiscussion()
        try await settle(&model, detail(comments: [(38, disclosure("A")), (39, disclosure("B"))]))
        let path = try #require(model.rows(for: .comment(38), page: page)?.first?.id)
        model.toggle(path, body: .comment(38), page: page)
        let heldA = try #require(model.work)
        model.toggle(path, body: .comment(39), page: page)
        let workB = try #require(model.work)
        #expect(workB.body == .comment(39))
        let result3 = model.install([], for: heldA)
        #expect(!result3, "Preempted work cannot install")
        let result4 = model.install(GitHubDescription.rootRows("B"), for: workB)
        #expect(result4)
        let requeued = try #require(model.work)
        #expect(requeued.body == .comment(38))
        #expect(requeued.token != heldA.token)
        let result5 = model.install(GitHubDescription.rootRows("A"), for: requeued)
        #expect(result5)
        #expect(text(of: model, .comment(38)) == ["A"])
        #expect(text(of: model, .comment(39)) == ["B"])

        // collapsing A while its requeued work is held drops that work.
        try await settle(&model, detail(comments: [(38, disclosure("A2")), (39, disclosure("B"))]))
        let heldA2 = try #require(model.work)
        model.toggle(path, body: .comment(38), page: page)
        #expect(model.work == nil)
        let result6 = model.install([], for: heldA2)
        #expect(!result6)
    }

    @Test func localChangesKeepNeighborRangesAndTypedOwners() async throws {
        let read = try detail(
            comments: [(38, disclosure("comment")), (39, disclosure("neighbor"))], reviews: [(38, disclosure("review"))]
        )
        var model = GitHubDiscussion()
        await settle(&model, read)
        for body in [GitHubDiscussion.Body.comment(39), .review(38)] {
            let path = try #require(model.rows(for: body, page: page)?.first?.id)
            model.toggle(path, body: body, page: page)
            let work = try #require(model.work)
            let result7 = model.install(GitHubDescription.rootRows("kept"), for: work)
            #expect(result7)
        }
        let neighbor = model.commentCells.filter { $0.id.body == .comment(39) }.map(\.id)
        let review = model.reviewCells.map(\.id)
        let path = try #require(model.rows(for: .comment(38), page: page)?.first?.id)
        model.toggle(path, body: .comment(38), page: page)
        let obsolete = try #require(model.work)
        model.toggle(path, body: .comment(38), page: page)
        model.toggle(path, body: .comment(38), page: page)
        let result8 = model.install([], for: obsolete)
        #expect(!result8)
        let work = try #require(model.work)
        let result9 = model.install(GitHubDescription.rootRows("new"), for: work)
        #expect(result9)
        #expect(model.commentCells.map(\.id.body) == [
            .comment(38),
            .comment(38),
            .comment(38),
            .comment(39),
            .comment(39),
            .comment(39),
        ])
        model.toggle(path, body: .comment(38), page: page)
        #expect(model.commentCells.filter { $0.id.body == .comment(38) }.count == 2)
        await settle(&model, read)
        #expect(model.commentCells.filter { $0.id.body == .comment(39) }.map(\.id) == neighbor)
        #expect(model.reviewCells.map(\.id) == review)
    }

    @Test func sameIDOwnersRemainIndependentAcrossRefresh() async throws {
        var model = GitHubDiscussion()
        try await settle(&model, detail(comments: [(38, disclosure("old"))], reviews: [(38, disclosure("old"))]))
        let path = try #require(model.rows(for: .comment(38), page: page)?.first?.id)
        model.toggle(path, body: .comment(38), page: page)
        let original = try #require(model.work)
        try await settle(
            &model,
            detail(comments: [(38, disclosure("old"))], reviews: [(38, disclosure("changed review"))])
        )
        #expect(model.work == original)
        #expect(model.rows(for: .review(38), page: page)?.first?.expanded == false)
        let result10 = model.install(GitHubDescription.rootRows("old"), for: original)
        #expect(result10)
        try await settle(&model, detail(comments: [(38, disclosure("new"))]))
        #expect(model.rows(for: .comment(38), page: page)?.first?.id == path)
        #expect(model.rows(for: .comment(38), page: page)?.first?.expanded == true)
        #expect(model.rows(for: .review(38), page: page) == nil)
    }

    /// An edited body keeps its open section while its new scan is held.
    @Test func editedBodyKeepsOpenSectionAcrossHeldDiscovery() async throws {
        var model = GitHubDiscussion()
        try await settle(&model, detail(comments: [(38, disclosure("old"))]))
        let path = try #require(model.rows(for: .comment(38), page: page)?.first?.id)
        model.toggle(path, body: .comment(38), page: page)
        try model.show(detail(comments: [(38, disclosure("new"))]), page: page)
        let held = try #require(model.discovery)
        #expect(model.rows(for: .comment(38), page: page) == nil)
        let result11 = await model.adopt(GitHubDiscussion.discover(held.candidates), for: held)
        #expect(result11)
        #expect(model.rows(for: .comment(38), page: page)?.first?.expanded == true)
        #expect(model.work?.request.source.contains("new") == true)
    }

    @Test func obsoleteTokensCannotInstallAfterSourceReversionOrReopening() async throws {
        var model = GitHubDiscussion()
        let a = try detail(comments: [(38, disclosure("A"))])
        await settle(&model, a)
        let path = try #require(model.rows(for: .comment(38), page: page)?.first?.id)
        model.toggle(path, body: .comment(38), page: page)
        let original = try #require(model.work)
        try await settle(&model, detail(comments: [(38, disclosure("B"))]))
        await settle(&model, a)
        let reverted = try #require(model.work)
        #expect(reverted.token != original.token)
        let result12 = model.install([], for: original)
        #expect(!result12)
        model.toggle(path, body: .comment(38), page: page)
        #expect(model.work == nil)
        model.toggle(path, body: .comment(38), page: page)
        let result13 = model.install([], for: reverted)
        #expect(!result13)
    }
}

private final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    var value: Int {
        lock.withLock { count }
    }

    func add() {
        lock.withLock { count += 1 }
    }
}
