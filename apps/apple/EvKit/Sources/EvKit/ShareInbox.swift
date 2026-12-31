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
        let acknowledged = ledger()
        let shares = (try? fm.contentsOfDirectory(atPath: root.path(percentEncoded: false))) ?? []
        return shares.sorted().filter { !$0.hasPrefix(".") }.flatMap { name in
            let folder = root.appending(path: name, directoryHint: .isDirectory)
            let files = (try? fm.contentsOfDirectory(atPath: folder.path(percentEncoded: false))) ?? []
            return files.sorted().filter { !$0.hasPrefix(".") && !acknowledged.contains("\(name)/\($0)") }
                .map { folder.appending(path: $0) }
        }
    }

    /// A shared file's name within the inbox, `share/file`: the same
    /// across launches, wherever the container is.
    public func name(of file: URL) -> String? {
        let share = file.deletingLastPathComponent()
        guard share.deletingLastPathComponent().standardizedFileURL.pathComponents
            == root.standardizedFileURL.pathComponents
        else { return nil }
        return "\(share.lastPathComponent)/\(file.lastPathComponent)"
    }

    /// The file a name from `name(of:)` stands for.
    public func file(named name: String) -> URL {
        root.appending(path: name)
    }

    /// These pictures are safe elsewhere: their files go, and a share
    /// left with none goes too. A file that cannot be removed is marked
    /// instead, which `waiting` honours across launches, so it is never
    /// offered again. Each file has a marker of its own: two cleanups
    /// that overlap never undo each other's record, as rewrites of one
    /// shared ledger did (#1893). Returns the files neither removed nor
    /// recorded, which the caller must go on treating as taken.
    @discardableResult
    public func acknowledge(_ files: [URL]) -> [URL] {
        let fm = FileManager.default
        var stuck: [String: URL] = [:]
        for file in files {
            guard let name = name(of: file) else { continue }
            do {
                try fm.removeItem(at: file)
            } catch where fm.fileExists(atPath: file.path(percentEncoded: false)) {
                stuck[name] = file
                continue
            } catch {}
            let folder = file.deletingLastPathComponent()
            if (try? fm.contentsOfDirectory(atPath: folder.path(percentEncoded: false)))?.isEmpty == true {
                try? fm.removeItem(at: folder)
            }
        }
        // still there: marked, so no page takes it back.
        return mark(Array(stuck.values))
    }

    /// Marks these pictures as safe elsewhere without removing them:
    /// `waiting` leaves them out from now on, across launches, until
    /// they are gone. A caller about to forget the only other record of
    /// them marks them first (#1893). Returns those still there that
    /// could not be marked.
    public func mark(_ files: [URL]) -> [URL] {
        let fm = FileManager.default
        return files.filter { file in
            guard let name = name(of: file), fm.fileExists(atPath: file.path(percentEncoded: false)) else {
                return false
            }
            let marker = markers.appending(path: name)
            do {
                try fm.createDirectory(at: marker.deletingLastPathComponent(), withIntermediateDirectories: true)
                try Data().write(to: marker, options: .atomic)
                return false
            } catch {
                return true
            }
        }
    }

    /// One empty file per acknowledged picture that could not be
    /// removed, `share/file` under this folder.
    private var markers: URL {
        root.appending(path: ".acknowledged.d", directoryHint: .isDirectory)
    }

    /// The pictures acknowledged but still there: the marked ones, and
    /// those in the single ledger earlier versions wrote. Markers of
    /// files gone since go too.
    private func ledger() -> Set<String> {
        let fm = FileManager.default
        var names: Set<String> = []
        if let data = try? Data(contentsOf: root.appending(path: ".acknowledged")) {
            names.formUnion((String(bytes: data, encoding: .utf8) ?? "").split(separator: "\n").map(String.init))
        }
        for share in (try? fm.contentsOfDirectory(atPath: markers.path(percentEncoded: false))) ?? [] {
            let folder = markers.appending(path: share, directoryHint: .isDirectory)
            for file in (try? fm.contentsOfDirectory(atPath: folder.path(percentEncoded: false))) ?? [] {
                let name = "\(share)/\(file)"
                if fm.fileExists(atPath: root.appending(path: name).path(percentEncoded: false)) {
                    names.insert(name)
                } else {
                    try? fm.removeItem(at: folder.appending(path: file))
                }
            }
        }
        return names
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
        public enum Omission: Error, Equatable, CaseIterable {
            case fileUnavailable
            case unreadable
            case tooLarge
            case overShare
        }

        /// Copies the file at `source`, which may be valid only for this
        /// call, into the share; it throws when the picture is left out.
        public mutating func add(fileAt source: URL?) throws(Omission) {
            guard let source else { throw .fileUnavailable }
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
