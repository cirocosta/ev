@testable import EvKit
import Foundation
import Testing

/// Shared pictures reach the app once, whole and in order (#1777).
@Test func sharesAreAdoptedOnceOldestFirstInOrder() throws {
    let root = FileManager.default.temporaryDirectory.appending(path: "share-inbox-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: root) }
    let inbox = ShareInbox(root: root)
    #expect(inbox.isEmpty)
    #expect(inbox.adopt().isEmpty)

    let later = Date(timeIntervalSince1970: 2000)
    let earlier = Date(timeIntervalSince1970: 1000)
    try inbox.deliver([Data("c".utf8)], now: later)
    let many = (0 ..< 12).map { Data("\($0)".utf8) }
    try inbox.deliver(many, now: earlier)
    #expect(!inbox.isEmpty)

    #expect(inbox.adopt() == many + [Data("c".utf8)])
    #expect(inbox.isEmpty)
    #expect(inbox.adopt().isEmpty, "a share is adopted once")
}

@Test func anUnfinishedShareIsNotAdopted() throws {
    let root = FileManager.default.temporaryDirectory.appending(path: "share-inbox-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: root) }
    let half = root.appending(path: ".staging/0000000001000-x")
    try FileManager.default.createDirectory(at: half, withIntermediateDirectories: true)
    try Data("a".utf8).write(to: half.appending(path: "00"))
    let inbox = ShareInbox(root: root)
    #expect(inbox.isEmpty)
    #expect(inbox.adopt().isEmpty)
}

@Test func theShareLinkOpensNewSession() {
    #expect(Launch(link: ShareInbox.link) == .new(.typing))
}
