@testable import ev
import EvKit
import Foundation
import Testing

private let target = GitHub.DraftTarget(
    server: URL(string: "http://127.0.0.1:7448")!,
    repository: GitHub.Repository(owner: "o", name: "r"),
    purpose: "comment",
    kind: .issue,
    number: 7
)

private func comment(_ id: String) -> GitHub.Operation {
    var operation = GitHub.Operation(id: id, kind: "comment.create")
    operation.number = 7
    operation.body = "hello"
    return operation
}

/// A shelf whose directory is a file, so every save fails.
private func brokenShelf() throws -> GitHub.DraftShelf {
    let blocker = FileManager.default.temporaryDirectory.appendingPathComponent("blocker-\(UUID().uuidString)")
    try Data("a file".utf8).write(to: blocker)
    return GitHub.DraftShelf(url: blocker.appendingPathComponent("github-drafts.json"))
}

private func shelf() -> GitHub.DraftShelf {
    GitHub.DraftShelf(url: FileManager.default.temporaryDirectory
        .appendingPathComponent("drafts-\(UUID().uuidString).json"))
}

/// The write a draft sends leaves only once its id is on disk.
@MainActor
struct DraftsTests {
    @Test func aWriteWhoseIdCannotBeKeptIsNotSent() async throws {
        let drafts = try Drafts(shelf: brokenShelf())
        var typed = drafts.draft(target, base: nil)
        typed.edit(body: "hello")
        drafts.put(typed)
        var posts = 0
        await #expect(throws: (any Error).self) {
            try await drafts.submit(target, base: nil, make: comment) { _ in posts += 1 }
        }
        #expect(posts == 0, "nothing leaves without its id kept")
        #expect(drafts.all[target]?.submission == nil, "the draft stays editable")
        #expect(drafts.all[target]?.body == "hello")
    }

    @Test func aKeptIdIsSentAgainAfterALostReplyAndARelaunch() async throws {
        let shelf = shelf()
        let drafts = Drafts(shelf: shelf)
        var typed = drafts.draft(target, base: nil)
        typed.edit(body: "hello")
        drafts.put(typed)
        var sent: [String] = []
        try await drafts.submit(target, base: nil, make: comment) { operation in
            sent.append(operation.id)
            // the reply is lost.
            drafts.failed(target, operation: operation.id, URLError(.networkConnectionLost))
        }
        let relaunched = Drafts(shelf: shelf)
        #expect(relaunched.all[target]?.submission?.outcome == .pending)
        try await relaunched.submit(target, base: nil, make: comment) { sent.append($0.id) }
        #expect(sent.count == 2)
        #expect(sent.first == sent.last, "the same write, under its id")
    }
}
