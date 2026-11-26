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

/// A shelf that fails while jammed: a directory stands where the file
/// goes, so an atomic write cannot replace it. Unjammed, saves succeed.
private struct Jam {
    let shelf: GitHub.DraftShelf

    func jam() throws {
        try? FileManager.default.removeItem(at: shelf.url)
        try FileManager.default.createDirectory(at: shelf.url, withIntermediateDirectories: true)
        try Data("x".utf8).write(to: shelf.url.appendingPathComponent("keep"))
    }

    /// Puts back what was on disk before the jam.
    func unjam(restoring kept: Data?) throws {
        try FileManager.default.removeItem(at: shelf.url)
        if let kept {
            try kept.write(to: shelf.url)
        }
    }
}

/// Edits and receipts saved after Send (#1588): a failed save keeps the
/// newer text in memory and says so; the write keeps its id.
@MainActor
struct DraftSaveFailureTests {
    private func applied(_ id: String) -> GitHub.OperationStatus {
        GitHub.OperationStatus(id: id, phase: "applied")
    }

    @Test func aFailedSaveKeepsTheNewerTextAndARetrySurvivesARelaunch() async throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf)
        var typed = drafts.draft(target, base: nil)
        typed.edit(body: "revision 1")
        drafts.put(typed)
        var sent: GitHub.Operation?
        try await drafts.submit(target, base: nil, make: comment) { sent = $0 }
        let a = try #require(sent)
        #expect(drafts.unsaved.isEmpty)

        let committed = try Data(contentsOf: shelf.url)
        try jam.jam()
        var newer = try #require(drafts.all[target])
        newer.edit(body: "revision 2")
        drafts.put(newer)
        #expect(drafts.unsaved.contains(target), "the person is told the newer text is only in memory")
        #expect(drafts.all[target]?.body == "revision 2", "the editor keeps the newer text")

        // A's receipt arrives; its save fails too.
        let done = drafts.settle(target, applied(a.id))
        #expect(!done, "revision 2 was typed after A was sent")
        #expect(drafts.all[target]?.body == "revision 2")
        #expect(drafts.all[target]?.submission == nil)
        #expect(drafts.unsaved.contains(target))

        // killed now, a relaunch finds only the last committed text.
        try jam.unjam(restoring: committed)
        let killed = Drafts(shelf: shelf)
        #expect(killed.all[target]?.body == "revision 1")
        #expect(killed.all[target]?.submission?.operation.id == a.id)

        // a retry saves what is in memory, and a relaunch finds it.
        #expect(drafts.saveAgain())
        #expect(drafts.unsaved.isEmpty)
        let relaunched = Drafts(shelf: shelf)
        #expect(relaunched.all[target]?.body == "revision 2")
        #expect(relaunched.all[target]?.submission == nil)
    }

    @Test func aLostReceiptSaveConvergesUnderTheSameIdWithoutASecondEffect() async throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf)
        var typed = drafts.draft(target, base: nil)
        typed.edit(body: "revision 1")
        drafts.put(typed)
        // GitHub as the server sees it: one effect per operation id.
        var effects: Set<String> = []
        var posts: [String] = []
        try await drafts.submit(target, base: nil, make: comment) { operation in
            posts.append(operation.id)
            effects.insert(operation.id)
        }
        var newer = try #require(drafts.all[target])
        newer.edit(body: "revision 2")
        drafts.put(newer)
        #expect(drafts.unsaved.isEmpty, "revision 2 is on disk")

        let committed = try Data(contentsOf: shelf.url)
        try jam.jam()
        _ = drafts.settle(target, applied(posts[0]))
        #expect(drafts.unsaved.contains(target))
        try jam.unjam(restoring: committed)

        // reopened: A is pending on disk, beside revision 2.
        let reopened = Drafts(shelf: shelf)
        #expect(reopened.all[target]?.submission?.operation.id == posts[0])
        #expect(reopened.all[target]?.body == "revision 2")
        try await reopened.submit(target, base: nil, make: comment) { operation in
            posts.append(operation.id)
            effects.insert(operation.id)
            _ = reopened.settle(target, applied(operation.id))
        }
        #expect(posts.count == 2)
        #expect(Set(posts).count == 1, "resolved by its existing id, never a new one")
        #expect(effects.count == 1, "no second GitHub effect")
        #expect(reopened.all[target]?.body == "revision 2", "the newer edit is not cleared")
        #expect(reopened.all[target]?.submission == nil)
        #expect(Drafts(shelf: shelf).all[target]?.body == "revision 2")
    }

    @Test func aFailedCleanupAfterPostingStaysVisibleAndConvergesUnderTheSameId() async throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf)
        var typed = drafts.draft(target, base: nil)
        typed.edit(body: "posted once")
        drafts.put(typed)
        var effects: Set<String> = []
        var posts: [String] = []
        try await drafts.submit(target, base: nil, make: comment) { operation in
            posts.append(operation.id)
            effects.insert(operation.id)
        }

        // applied with nothing typed since: done, but the removal fails.
        let committed = try Data(contentsOf: shelf.url)
        try jam.jam()
        let done = drafts.settle(target, applied(posts[0]))
        #expect(done, "GitHub has the write")
        #expect(drafts.all[target] == nil)
        #expect(drafts.cleanupPending(target), "posted, with the local cleanup still to do")
        try jam.unjam(restoring: committed)

        // a relaunch before the cleanup is saved finds A pending again.
        let reopened = Drafts(shelf: shelf)
        #expect(reopened.all[target]?.submission?.operation.id == posts[0])
        #expect(!reopened.cleanupPending(target))
        try await reopened.submit(target, base: nil, make: comment) { operation in
            posts.append(operation.id)
            effects.insert(operation.id)
            #expect(reopened.settle(target, applied(operation.id)))
        }
        #expect(Set(posts) == [posts[0]], "observed under its id, never a new one")
        #expect(effects.count == 1, "exactly one remote effect")
        #expect(reopened.all[target] == nil)
        #expect(Drafts(shelf: shelf).all[target] == nil, "the cleanup is on disk now")

        // the first process retries its cleanup: it writes, it does not send.
        #expect(drafts.saveAgain())
        #expect(!drafts.cleanupPending(target))
        #expect(Drafts(shelf: shelf).all[target] == nil)
        #expect(effects.count == 1)
    }

    /// The sheet's own steps for a composer opened and closed untouched:
    /// it puts an empty draft on open and removes it on close.
    @Test func anUntouchedComposerWhoseDeletionFailedReopensUsableNotPosted() throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf)
        try jam.jam()
        drafts.put(drafts.draft(target, base: nil))
        drafts.remove(target)
        #expect(drafts.unsaved.contains(target), "the deletion did not reach disk")
        #expect(!drafts.cleanupPending(target), "nothing left EV: no Posted badge")

        // reopened: the sheet makes a draft again and the composer is usable.
        drafts.put(drafts.draft(target, base: nil))
        let reopened = try #require(drafts.all[target])
        #expect(reopened.submission == nil)
        #expect(reopened.revision == 0, "nothing typed, so no save warning either")
        try jam.unjam(restoring: nil)
    }

    @Test func aLaterSuccessfulSaveClearsTheWarning() throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf)
        try jam.jam()
        var typed = drafts.draft(target, base: nil)
        typed.edit(body: "hello")
        drafts.put(typed)
        #expect(drafts.unsaved.contains(target))
        try jam.unjam(restoring: nil)
        typed.edit(body: "hello again")
        drafts.put(typed)
        #expect(drafts.unsaved.isEmpty)
        #expect(Drafts(shelf: shelf).all[target]?.body == "hello again")
    }
}
