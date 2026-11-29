@testable import EvKit
import Foundation
import os
import Testing

/// Shared pictures reach the app whole and in order, and go only when
/// the app says they are safe (#1777).
struct ShareInboxTests {
    let root = FileManager.default.temporaryDirectory.appending(path: "share-inbox-\(UUID().uuidString)")
    let sources = FileManager.default.temporaryDirectory.appending(path: "share-sources-\(UUID().uuidString)")

    /// A source file of `size` bytes, as a provider hands one over.
    func source(_ name: String, size: Int = 3) throws -> URL {
        try FileManager.default.createDirectory(at: sources, withIntermediateDirectories: true)
        let url = sources.appending(path: name)
        try Data(repeating: 7, count: size).write(to: url)
        return url
    }

    @Test func aShareIsWaitingUntilAcknowledgedOldestFirst() throws {
        let inbox = ShareInbox(root: root)
        #expect(inbox.waiting().isEmpty)
        var later = try inbox.stage(now: Date(timeIntervalSince1970: 2000))
        try later.add(fileAt: source("c"))
        var earlier = try inbox.stage(now: Date(timeIntervalSince1970: 1000))
        for i in 0 ..< 3 {
            try earlier.add(fileAt: source("e\(i)"))
        }
        // staged, not published: the app sees nothing yet.
        #expect(inbox.waiting().isEmpty)
        try later.publish()
        try earlier.publish()
        let waiting = inbox.waiting()
        #expect(waiting.map(\.lastPathComponent) == ["00", "01", "02", "00"])

        // reading takes nothing: a relaunch before acknowledgement still has them all.
        #expect(ShareInbox(root: root).waiting() == waiting)
        inbox.acknowledge([waiting[0]])
        #expect(inbox.waiting() == Array(waiting.dropFirst()))
        inbox.acknowledge(Array(waiting.dropFirst()))
        #expect(inbox.waiting().isEmpty)
        let left = try FileManager.default.contentsOfDirectory(atPath: root.path(percentEncoded: false))
        #expect(left.filter { !$0.hasPrefix(".") }.isEmpty)
    }

    /// A large set and a failing provider: what does not fit, or cannot
    /// be read, is left out and said so; the rest is one share.
    @Test func omittedPicturesAreNamedAndTheRestPublished() throws {
        let inbox = ShareInbox(root: root)
        var share = try inbox.stage(fileLimit: 10, shareLimit: 25)
        var omitted: [ShareInbox.Staging.Omission] = []
        let files = try [
            source("a", size: 8), source("big", size: 11), source("b", size: 8), source("c", size: 8),
            source("d", size: 8), sources.appending(path: "missing"),
        ]
        for file in files {
            do throws(ShareInbox.Staging.Omission) {
                try share.add(fileAt: file)
            } catch {
                omitted.append(error)
            }
        }
        #expect(omitted == [.tooLarge, .overShare, .unreadable])
        #expect(share.count == 3 && share.bytes == 24)
        try share.publish()
        #expect(inbox.waiting().count == 3)
    }

    /// A file that cannot be removed is recorded instead, and stays out
    /// of the inbox for this process and the next.
    @Test func anAcknowledgedFileThatCannotBeRemovedIsNotOfferedAgain() throws {
        let inbox = ShareInbox(root: root)
        var share = try inbox.stage()
        try share.add(fileAt: source("a"))
        try share.add(fileAt: source("b"))
        let folder = try #require(try share.publish())
        let files = inbox.waiting()
        // a folder that refuses removal of its files.
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: folder.path())
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: folder.path()) }
        #expect(inbox.acknowledge([files[0]]).isEmpty, "recorded, so durably acknowledged")
        #expect(FileManager.default.fileExists(atPath: files[0].path(percentEncoded: false)), "unlink failed")
        #expect(inbox.waiting() == [files[1]])
        #expect(ShareInbox(root: root).waiting() == [files[1]], "and after a relaunch")
        #expect(inbox.name(of: files[1]).map(inbox.file(named:)) == files[1])
    }

    /// Cleanups that overlap, each of a file that cannot be removed:
    /// every one is recorded, none lost to another's write, so a fresh
    /// inbox offers none of them again (#1893).
    @Test func overlappingAcknowledgementsAreAllRecorded() throws {
        let inbox = ShareInbox(root: root)
        var folders: [URL] = []
        for s in 0 ..< 4 {
            var share = try inbox.stage(now: Date(timeIntervalSince1970: Double(1000 + s)))
            for i in 0 ..< 16 {
                try share.add(fileAt: source("s\(s)f\(i)"))
            }
            try folders.append(#require(try share.publish()))
        }
        let files = inbox.waiting()
        #expect(files.count == 64)
        for folder in folders {
            try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: folder.path())
        }
        defer {
            for folder in folders {
                try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: folder.path())
            }
        }
        let stuck = OSAllocatedUnfairLock(initialState: [URL]())
        DispatchQueue.concurrentPerform(iterations: files.count) { i in
            let left = ShareInbox(root: root).acknowledge([files[i]])
            stuck.withLock { $0 += left }
        }
        #expect(stuck.withLock(\.self).isEmpty)
        #expect(ShareInbox(root: root).waiting().isEmpty, "an acknowledged file is offered again")
    }

    /// A file recorded in the single ledger an earlier version wrote is
    /// still not offered after an update.
    @Test func theEarlierLedgerIsStillHonoured() throws {
        let inbox = ShareInbox(root: root)
        var share = try inbox.stage()
        try share.add(fileAt: source("a"))
        try share.add(fileAt: source("b"))
        try share.publish()
        let files = inbox.waiting()
        let name = try #require(inbox.name(of: files[0]))
        try Data(name.utf8).write(to: root.appending(path: ".acknowledged"))
        #expect(inbox.waiting() == [files[1]])
    }

    @Test func anEmptyShareIsNotPublished() throws {
        let inbox = ShareInbox(root: root)
        let share = try inbox.stage()
        #expect(try share.publish() == nil)
        #expect(!FileManager.default.fileExists(atPath: share.folder.path(percentEncoded: false)))
        #expect(inbox.waiting().isEmpty)
    }

    @Test func anAbandonedStagingIsClearedLater() throws {
        let inbox = ShareInbox(root: root)
        var old = try inbox.stage(now: .now.addingTimeInterval(-7200))
        try old.add(fileAt: source("x"))
        // created now on disk; the next stage an hour on clears it.
        _ = try inbox.stage(now: .now.addingTimeInterval(7200))
        #expect(!FileManager.default.fileExists(atPath: old.folder.path(percentEncoded: false)))
        #expect(inbox.waiting().isEmpty)
    }
}
