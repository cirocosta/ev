@testable import ev
import EvKit
import Foundation
import Testing
import UIKit

/// A New Session page takes only the shared pictures its draft has room
/// for, prepares them one at a time, and a picture leaves the inbox only
/// once it is safe elsewhere (#1777). Nothing here uploads or starts a
/// session.
@MainActor
struct ShareIntakeTests {
    let root = FileManager.default.temporaryDirectory.appending(path: "share-intake-\(UUID().uuidString)")

    /// An inbox holding one published share of `count` pictures: real
    /// PNGs, or text no decoder reads.
    func inbox(sharing count: Int, images: Bool = false) throws -> ShareInbox {
        let inbox = ShareInbox(root: root)
        let sources = root.deletingLastPathComponent().appending(path: "src-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: sources, withIntermediateDirectories: true)
        var share = try inbox.stage()
        for i in 0 ..< count {
            let file = sources.appending(path: "\(i)")
            let png = UIGraphicsImageRenderer(size: CGSize(width: 40, height: 40)).pngData { context in
                UIColor.systemBlue.setFill()
                context.fill(CGRect(x: 0, y: 0, width: 40, height: 40))
            }
            try (images ? png : Data("picture \(i)".utf8)).write(to: file)
            try share.add(fileAt: file)
        }
        try share.publish()
        return inbox
    }

    /// Waits until `done`, a bounded number of times.
    func until(_ done: () async -> Bool) async {
        for _ in 0 ..< 1000 where await !done() {
            try? await Task.sleep(for: .milliseconds(2))
        }
    }

    /// Seven photos in the draft and three shared: one is claimed, and
    /// all three stay in the inbox until the one claimed is safe.
    @Test func sevenInTheDraftAndThreeSharedTakesOne() async throws {
        let inbox = try inbox(sharing: 3)
        let intake = ShareIntake(inbox: inbox)
        let claimed = await intake.claim(room: StartPhoto.limit - 7)
        #expect(claimed.map(\.lastPathComponent) == ["00"])
        #expect(inbox.waiting().count == 3, "claimed is not acknowledged")
        #expect(await intake.available().count == 2, "the one claimed is held, the rest offered")
        intake.acknowledge(claimed)
        await until { inbox.waiting().count == 2 }
        #expect(inbox.waiting().count == 2)
    }

    @Test func aFullDraftClaimsAndRemovesNothing() async throws {
        let inbox = try inbox(sharing: 3)
        let intake = ShareIntake(inbox: inbox)
        #expect(await intake.claim(room: 0).isEmpty)
        #expect(inbox.waiting().count == 3)
        #expect(await intake.available().count == 3)
    }

    /// Claimed, then the page goes or the app ends before the photos
    /// were kept: every picture is still there for the next page.
    @Test func leavingBetweenClaimAndAcknowledgementLosesNothing() async throws {
        let inbox = try inbox(sharing: 3)
        var page: ShareIntake? = ShareIntake(inbox: inbox)
        let claimed = await page?.claim(room: 8) ?? []
        #expect(claimed.count == 3)
        #expect(await ShareIntake(inbox: inbox).available().isEmpty, "another page does not take them twice")
        page = nil
        #expect(!ShareIntake.isClaimed(claimed[0]))
        #expect(await ShareIntake(inbox: inbox).available().count == 3)
        // or the app ends: a new process sees the same inbox.
        #expect(ShareInbox(root: root).waiting().count == 3)
    }

    /// A picture that cannot be read stays in the inbox, and the page
    /// does not try it again.
    @Test func aFailedImportStaysInTheInbox() async throws {
        let inbox = try inbox(sharing: 2)
        let intake = ShareIntake(inbox: inbox)
        let claimed = await intake.claim(room: 8)
        #expect(await ShareIntake.prepare(claimed[0]) == nil, "text is no picture")
        intake.fail(claimed[0])
        #expect(inbox.waiting().count == 2)
        #expect(await intake.available().isEmpty, "not offered to this page again")
        #expect(await ShareIntake(inbox: inbox).available().map(\.lastPathComponent) == ["00"])
    }

    /// A file cleanup could neither remove nor record stays taken: no
    /// page adopts it again while the app runs.
    @Test func aFileCleanupCouldNotAcknowledgeStaysTaken() async throws {
        let inbox = try inbox(sharing: 2)
        let intake = ShareIntake(inbox: inbox) { files in files }
        let claimed = await intake.claim(room: 1)
        await intake.acknowledge(claimed).value
        #expect(ShareIntake.isClaimed(claimed[0]))
        #expect(await ShareIntake(inbox: inbox).available().map(\.lastPathComponent) == ["01"])
    }

    @Test func goalWaitsForInboxDiscoveryBeforeChoosingItsPayload() async throws {
        let inbox = try inbox(sharing: 1, images: true)
        let photos = DraftPhotos(shares: ShareIntake(inbox: inbox))
        let start = SessionStart()
        let draft = Draft(text: "ship it", revision: 1, mode: .goal)
        start.restoring = true
        #expect(!start.payload(resuming: nil, draft: draft, photos: photos).canSend)
        start.restoring = false
        photos.adoptShares { _ in Issue.record("could not prepare shared photo") }
        // The main actor has not yielded to the inbox scan yet.
        let checking = start.payload(resuming: nil, draft: draft, photos: photos)
        #expect(!checking.canSend && !checking.goalPhotoConflict)
        await until { photos.items.count == 1 }
        let ready = start.payload(resuming: nil, draft: draft, photos: photos)
        #expect(!ready.canSend && ready.goalPhotoConflict && ready.photos.count == 1)
    }

    /// Removing a shared photo takes its thumbnail out at once; the file
    /// goes on a worker, and while that is held no adoption, on this page
    /// or another, takes it back.
    @Test func aRemovalHeldInCleanupIsNotAdoptedAgain() async throws {
        let inbox = try inbox(sharing: 2, images: true)
        let gate = CleanupGate()
        let intake = ShareIntake(inbox: inbox) { files in
            await gate.wait()
            return inbox.acknowledge(files)
        }
        let photos = DraftPhotos(shares: intake)
        photos.adoptShares { _ in }
        await until { photos.items.count == 2 && photos.preparing == 0 }
        #expect(photos.items.compactMap(\StartPhoto.source).count == 2)

        let removed = try #require(photos.items.first)
        photos.remove(removed)
        #expect(photos.items.count == 1, "the thumbnail goes at once")
        let file = try #require(removed.source)
        #expect(FileManager.default.fileExists(atPath: file.path(percentEncoded: false)), "cleanup is held")
        #expect(ShareIntake.isClaimed(file))

        // activation adopts again, here and on another page: not this file.
        photos.adoptShares { _ in }
        await until { photos.preparing == 0 }
        #expect(photos.items.count == 1)
        #expect(await ShareIntake(inbox: inbox).claim(room: 8).isEmpty)

        await gate.release()
        await until { !ShareIntake.isClaimed(file) }
        #expect(!FileManager.default.fileExists(atPath: file.path(percentEncoded: false)))
        #expect(inbox.waiting().count == 1)
    }
}

/// Holds a cleanup until the test lets it go.
private actor CleanupGate {
    private var isOpen = false
    private var waiting: [CheckedContinuation<Void, Never>] = []

    func wait() async {
        guard !isOpen else { return }
        await withCheckedContinuation { waiting.append($0) }
    }

    func release() {
        isOpen = true
        waiting.forEach { $0.resume() }
        waiting = []
    }
}
