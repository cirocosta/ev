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

/// Typing is kept in memory at once and written once it rests (#1680),
/// off the main actor: a save writes every draft, so one per keystroke
/// cost the main actor a whole file each time. A change not yet written
/// never reads as saved, and only the draft typed in reads as saving.
@MainActor
struct DraftTypingTests {
    private let other = GitHub.DraftTarget(
        server: URL(string: "http://127.0.0.1:7448")!,
        repository: GitHub.Repository(owner: "o", name: "r"),
        purpose: "comment",
        kind: .issue,
        number: 8
    )

    private func typed(_ drafts: Drafts, _ body: String, _ into: GitHub.DraftTarget = target) {
        var draft = drafts.draft(into, base: nil)
        draft.edit(body: body)
        drafts.type(draft)
    }

    @Test func keystrokesAreNotWrittenOneByOne() async {
        let shelf = shelf()
        let drafts = Drafts(shelf: shelf, rest: .seconds(60))
        for n in 1 ... 50 {
            typed(drafts, String(repeating: "x", count: n))
        }
        #expect(!FileManager.default.fileExists(atPath: shelf.url.path), "no keystroke wrote the file")
        #expect(drafts.all[target]?.body.count == 50, "the editor has every keystroke")
        #expect(drafts.pending, "written later")
        #expect(drafts.unsaved.isEmpty, "a change on its way is not a failure")

        drafts.flush()
        await drafts.settled()
        #expect(!drafts.pending)
        #expect(Drafts(shelf: shelf).all[target]?.body.count == 50)
    }

    @Test func anEditIsWrittenByItselfWithinTheRest() async throws {
        let shelf = shelf()
        let drafts = Drafts(shelf: shelf, rest: .milliseconds(20))
        typed(drafts, "hello")
        for _ in 0 ..< 200 where drafts.pending {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(!drafts.pending)
        #expect(Drafts(shelf: shelf).all[target]?.body == "hello")
    }

    /// The review's case: a healthy shelf, the rest held. Only the draft
    /// typed in is saving; the write landing clears it.
    @Test func onlyTheDraftTypedInIsSavingUntilItsWriteLands() async {
        let shelf = shelf()
        let drafts = Drafts(shelf: shelf, rest: .seconds(60))
        var kept = drafts.draft(other, base: nil)
        kept.edit(body: "kept")
        drafts.put(kept)
        typed(drafts, "hello")
        typed(drafts, "hello again")
        #expect(drafts.saving == [target], "only the edited draft is in memory alone")
        #expect(drafts.unsaved.isEmpty, "saving, not failed")

        drafts.flush()
        await drafts.settled()
        #expect(drafts.saving.isEmpty, "on disk: nothing left to say")
        #expect(drafts.unsaved.isEmpty)
        let reopened = Drafts(shelf: shelf)
        #expect(reopened.all[target]?.body == "hello again")
        #expect(reopened.all[other]?.body == "kept")
    }

    @Test func aFailedBackgroundWriteTurnsSavingIntoTheWarning() async throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf, rest: .seconds(60))
        try jam.jam()
        typed(drafts, "hello")
        #expect(drafts.saving == [target])
        #expect(drafts.unsaved.isEmpty, "not written yet, so not failed yet")
        drafts.flush()
        await drafts.settled()
        #expect(drafts.saving.isEmpty)
        #expect(drafts.unsaved.contains(target), "the failed write is said, with Save Again")
        #expect(drafts.saveError != nil)

        // typing again with the disk back: the warning stays until written.
        try jam.unjam(restoring: nil)
        typed(drafts, "hello again")
        #expect(drafts.unsaved.contains(target), "a pending save does not read as saved")
        drafts.flush()
        await drafts.settled()
        #expect(drafts.unsaved.isEmpty)
        #expect(Drafts(shelf: shelf).all[target]?.body == "hello again")
    }

    @Test func typingDuringAWriteStaysSaving() async {
        let shelf = shelf()
        let drafts = Drafts(shelf: shelf, rest: .seconds(60))
        typed(drafts, "one")
        drafts.flush()
        // typed after the write was asked for: not in it.
        typed(drafts, "one two")
        await drafts.settled()
        #expect(drafts.saving == [target], "the newer text is still only in memory")
        drafts.flush()
        await drafts.settled()
        #expect(drafts.saving.isEmpty)
        #expect(Drafts(shelf: shelf).all[target]?.body == "one two")
    }

    /// Steady typing that never pauses is written too: the wait starts at
    /// the first edit not yet written, and a keystroke does not restart it.
    @Test func steadyTypingIsWrittenWithinTheRest() async throws {
        let shelf = shelf()
        let drafts = Drafts(shelf: shelf, rest: .milliseconds(100))
        let start = ContinuousClock.now
        var n = 0
        while ContinuousClock.now - start < .milliseconds(600) {
            n += 1
            typed(drafts, String(repeating: "x", count: n))
            try await Task.sleep(for: .milliseconds(20))
        }
        // still typing: something is on disk already.
        let written = Drafts(shelf: shelf).all[target]?.body.count ?? 0
        #expect(written > 0, "a keystroke every 20 ms did not hold the write back")
    }

    @Test func saveAgainWritesAPendingChange() {
        let shelf = shelf()
        let drafts = Drafts(shelf: shelf, rest: .seconds(60))
        typed(drafts, "hello")
        #expect(drafts.saveAgain())
        #expect(!drafts.pending)
        #expect(Drafts(shelf: shelf).all[target]?.body == "hello")
    }

    @Test func sendWritesWhatWasTypedAndALaterRestKeepsItsId() async throws {
        let shelf = shelf()
        let drafts = Drafts(shelf: shelf, rest: .milliseconds(20))
        typed(drafts, "hello")
        // a write on its way when Send comes: Send's waits behind it.
        drafts.flush()
        var sent: GitHub.Operation?
        try await drafts.submit(target, base: nil, make: comment) { operation in
            sent = operation
            // the id is on disk before the write leaves.
            #expect(Drafts(shelf: shelf).all[target]?.submission?.operation.id == operation.id)
        }
        let a = try #require(sent)
        #expect(!drafts.pending, "Send wrote the typed text with its id")
        try await Task.sleep(for: .milliseconds(100))
        await drafts.settled()
        let relaunched = Drafts(shelf: shelf)
        #expect(relaunched.all[target]?.body == "hello")
        #expect(relaunched.all[target]?.submission?.operation.id == a.id)
    }
}

/// Send's barrier write failing with typing not yet on disk (#1708): the
/// typing must not stay "saving" for ever. It reads as not saved, with
/// Save Again, and nothing is sent.
@MainActor
struct DraftSendBarrierFailureTests {
    private func typed(_ drafts: Drafts, _ body: String) {
        var draft = drafts.draft(target, base: nil)
        draft.edit(body: body)
        drafts.type(draft)
    }

    private func failedSend(_ drafts: Drafts) async -> Int {
        var posts = 0
        await #expect(throws: (any Error).self) {
            try await drafts.submit(target, base: nil, make: comment) { _ in posts += 1 }
        }
        return posts
    }

    private func expectRecovers(_ drafts: Drafts, _ shelf: GitHub.DraftShelf, _ jam: Jam, posts: Int) throws {
        #expect(posts == 0, "nothing leaves without its id kept")
        #expect(drafts.saving.isEmpty, "not left saving with nothing on its way")
        #expect(drafts.unsaved.contains(target), "the typing reads as not saved, with Save Again")
        #expect(drafts.all[target]?.submission == nil, "the draft is as it was")
        #expect(drafts.all[target]?.body == "typed, then sent")
        try jam.unjam(restoring: nil)
        #expect(drafts.saveAgain())
        let reopened = Drafts(shelf: shelf)
        #expect(reopened.all[target]?.body == "typed, then sent")
        #expect(reopened.all[target]?.submission == nil)
    }

    /// Receipts and removals write through the same barrier: one that
    /// fails takes the waiting typing with it into the warning.
    @Test func aFailedRemovalDoesNotStrandTyping() throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf, rest: .seconds(60))
        let other = try GitHub.DraftTarget(
            server: #require(URL(string: "http://127.0.0.1:7448")), repository: GitHub.Repository(
                owner: "o",
                name: "r"
            ),
            purpose: "comment", kind: .issue, number: 8
        )
        drafts.put(drafts.draft(other, base: nil))
        typed(drafts, "typed, then sent")
        try jam.jam()
        drafts.remove(other)
        #expect(drafts.saving.isEmpty)
        #expect(drafts.unsaved.contains(target))
        try jam.unjam(restoring: nil)
        #expect(drafts.saveAgain())
        #expect(Drafts(shelf: shelf).all[target]?.body == "typed, then sent")
    }

    /// The edit waits for its rest when Send comes.
    @Test func withTheEditWaitingForItsRest() async throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf, rest: .seconds(60))
        typed(drafts, "typed, then sent")
        try jam.jam()
        let posts = await failedSend(drafts)
        try expectRecovers(drafts, shelf, jam, posts: posts)
    }

    /// The edit's write was asked for and waits in the writer when Send
    /// comes; Send's write replaces it.
    @Test func withTheEditQueuedInTheWriter() async throws {
        let shelf = shelf()
        let jam = Jam(shelf: shelf)
        let drafts = Drafts(shelf: shelf, rest: .seconds(60))
        let release = drafts.holdWriter()
        typed(drafts, "typed, then sent")
        drafts.flush()
        try jam.jam()
        // Send waits behind the held writer; let it go once Send is in line.
        Task.detached {
            try? await Task.sleep(for: .milliseconds(100))
            release()
        }
        let posts = await failedSend(drafts)
        // any answer still to come from the writer has come.
        try await Task.sleep(for: .milliseconds(50))
        try expectRecovers(drafts, shelf, jam, posts: posts)
    }
}
