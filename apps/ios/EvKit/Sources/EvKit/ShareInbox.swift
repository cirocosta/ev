import Foundation

/// Pictures shared to ev from another app, on their way to the New
/// Session page (#1777). The share extension stages each share in the
/// app group's container, one file at a time, and publishes it whole.
/// The app takes as many as its draft has room for and removes a file
/// only once the picture is safe elsewhere: started with, or removed by
/// the person. Nothing is sent from here.
public struct ShareInbox: Sendable {
    /// The app group the app and its share extension both reach.
    public static let group = "group.dev.cirocosta.ev.mobile"
    /// The most bytes of one shared file: an original larger than this
    /// is left out, and said so. The app shrinks what it keeps.
    public static let fileBytes = 50 << 20
    /// The most bytes of one share, so a large set never fills the disk.
    public static let shareBytes = 200 << 20

    let root: URL

    public init(root: URL) {
        self.root = root
    }

    /// The inbox in the app group's container; nil where the group is
    /// not granted, as in a build signed without it.
    public init?(group: String = ShareInbox.group) {
        guard let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group) else {
            return nil
        }
        self.init(root: container.appending(path: "share-inbox", directoryHint: .isDirectory))
    }

    /// The pictures of every published share, oldest share first, each
    /// share's in the order it was shared.
    public func waiting() -> [URL] {
        let fm = FileManager.default
        let shares = (try? fm.contentsOfDirectory(atPath: root.path(percentEncoded: false))) ?? []
        return shares.sorted().filter { !$0.hasPrefix(".") }.flatMap { name in
            let folder = root.appending(path: name, directoryHint: .isDirectory)
            let files = (try? fm.contentsOfDirectory(atPath: folder.path(percentEncoded: false))) ?? []
            return files.sorted().filter { !$0.hasPrefix(".") }.map { folder.appending(path: $0) }
        }
    }

    /// These pictures are safe elsewhere: their files go, and a share
    /// left with none goes too.
    public func acknowledge(_ files: [URL]) {
        let fm = FileManager.default
        for file in files where file.path(percentEncoded: false).hasPrefix(root.path(percentEncoded: false)) {
            try? fm.removeItem(at: file)
            let folder = file.deletingLastPathComponent()
            if (try? fm.contentsOfDirectory(atPath: folder.path(percentEncoded: false)))?.isEmpty == true {
                try? fm.removeItem(at: folder)
            }
        }
    }

    /// A share being written: files are copied in one at a time, then
    /// published together, so the app never sees half a share.
    public struct Staging: Sendable {
        public let folder: URL
        let inbox: ShareInbox
        let fileLimit: Int
        let shareLimit: Int
        public private(set) var count = 0
        public private(set) var bytes = 0

        /// Why a picture was left out of the share.
        public enum Omission: Error, Equatable {
            case unreadable
            case tooLarge
            case overShare
        }

        /// Copies the file at `source`, which may be valid only for this
        /// call, into the share; it throws when the picture is left out.
        public mutating func add(fileAt source: URL) throws(Omission) {
            guard let size = try? source.resourceValues(forKeys: [.fileSizeKey]).fileSize else { throw .unreadable }
            guard size <= fileLimit else { throw .tooLarge }
            guard bytes + size <= shareLimit else { throw .overShare }
            let target = folder.appending(path: String(format: "%02d", count))
            do {
                try FileManager.default.copyItem(at: source, to: target)
            } catch {
                throw .unreadable
            }
            count += 1
            bytes += size
        }

        /// Hands the share to the app, whole. Nil when nothing was added.
        @discardableResult
        public func publish() throws -> URL? {
            guard count >= 1 else {
                discard()
                return nil
            }
            let target = inbox.root.appending(path: folder.lastPathComponent, directoryHint: .isDirectory)
            try FileManager.default.moveItem(at: folder, to: target)
            return target
        }

        public func discard() {
            try? FileManager.default.removeItem(at: folder)
        }
    }

    /// Starts a share; staged shares older than an hour, left by an
    /// extension that ended mid-way, are cleared.
    public func stage(
        now: Date = .now, fileLimit: Int = ShareInbox.fileBytes, shareLimit: Int = ShareInbox.shareBytes
    ) throws -> Staging {
        let fm = FileManager.default
        let staging = root.appending(path: ".staging", directoryHint: .isDirectory)
        for name in (try? fm.contentsOfDirectory(atPath: staging.path(percentEncoded: false))) ?? [] {
            let old = staging.appending(path: name, directoryHint: .isDirectory)
            let attributes = try? fm.attributesOfItem(atPath: old.path(percentEncoded: false))
            let made = attributes?[.creationDate] as? Date ?? .distantPast
            if made < now.addingTimeInterval(-3600) {
                try? fm.removeItem(at: old)
            }
        }
        // milliseconds first, so shares sort oldest first by name.
        let name = String(format: "%013lld-", Int64(now.timeIntervalSince1970 * 1000)) + UUID().uuidString
        let folder = staging.appending(path: name, directoryHint: .isDirectory)
        try fm.createDirectory(at: folder, withIntermediateDirectories: true)
        return Staging(folder: folder, inbox: self, fileLimit: fileLimit, shareLimit: shareLimit)
    }
}
