@testable import ev
import EvKit
import Foundation
import Testing

/// A New Session page takes only the shared pictures its draft has room
/// for, and a picture leaves the inbox only once it is safe elsewhere
/// (#1777). Nothing here uploads or starts a session.
@MainActor
struct ShareIntakeTests {
    let root = FileManager.default.temporaryDirectory.appending(path: "share-intake-\(UUID().uuidString)")

    /// An inbox holding one published share of `count` small pictures.
    func inbox(sharing count: Int) throws -> ShareInbox {
        let inbox = ShareInbox(root: root)
        let sources = root.deletingLastPathComponent().appending(path: "src-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: sources, withIntermediateDirectories: true)
        var share = try inbox.stage()
        for i in 0 ..< count {
            let file = sources.appending(path: "\(i)")
            try Data("picture \(i)".utf8).write(to: file)
            try share.add(fileAt: file)
        }
        try share.publish()
        return inbox
    }

    /// Seven photos in the draft and three shared: one is taken, and all
    /// three stay in the inbox until the one taken is safe elsewhere.
    @Test func sevenInTheDraftAndThreeSharedTakesOne() async throws {
        let inbox = try inbox(sharing: 3)
        let intake = ShareIntake(inbox: inbox)
        let taken = await intake.take(room: StartPhoto.limit - 7)
        #expect(taken.map { $0.data.flatMap { String(bytes: $0, encoding: .utf8) } } == ["picture 0"])
        #expect(inbox.waiting().count == 3, "read is not acknowledged")
        #expect(await intake.available().count == 2, "the one taken is held, the rest offered")
        intake.acknowledge(taken.map(\.file))
        #expect(inbox.waiting().count == 2)
    }

    @Test func aFullDraftReadsAndRemovesNothing() async throws {
        let inbox = try inbox(sharing: 3)
        let intake = ShareIntake(inbox: inbox)
        #expect(await intake.take(room: 0).isEmpty)
        #expect(inbox.waiting().count == 3)
        #expect(await intake.available().count == 3)
    }

    /// Read, then the page goes or the app ends before the photos were
    /// kept: every picture is still there for the next page.
    @Test func leavingBetweenReadAndAcknowledgementLosesNothing() async throws {
        let inbox = try inbox(sharing: 3)
        var page: ShareIntake? = ShareIntake(inbox: inbox)
        let taken = await page?.take(room: 8) ?? []
        #expect(taken.count == 3)
        #expect(await ShareIntake(inbox: inbox).available().isEmpty, "another page does not take them twice")
        // the page goes away.
        page = nil
        #expect(!ShareIntake.isClaimed(taken[0].file))
        #expect(await ShareIntake(inbox: inbox).available().count == 3)
        // or the app ends: a new process sees the same inbox.
        #expect(ShareInbox(root: root).waiting().count == 3)
    }

    /// A picture that cannot be read stays in the inbox, and the page
    /// does not try it again.
    @Test func aFailedImportStaysInTheInbox() async throws {
        let inbox = try inbox(sharing: 2)
        let intake = ShareIntake(inbox: inbox)
        let taken = await intake.take(room: 8)
        intake.fail(taken[0].file)
        #expect(inbox.waiting().count == 2)
        #expect(await intake.available().isEmpty, "not offered to this page again")
        #expect(await ShareIntake(inbox: inbox).available().map(\.lastPathComponent) == ["00"])
    }
}
