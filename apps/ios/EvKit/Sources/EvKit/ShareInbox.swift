import Foundation

/// Pictures shared to ev from another app, on their way to the New
/// Session page (#1777). The share extension writes each share into a
/// folder of the app group's container and opens `ev://new`; the app
/// takes them into its draft and removes them. Nothing is sent: the
/// person reviews the pictures and starts the session.
public struct ShareInbox: Sendable {
    /// The app group the app and its share extension both reach.
    public static let group = "group.dev.cirocosta.ev.mobile"
    /// The link the extension opens: the New Session page, which then
    /// takes what waits here.
    public static let link = URL(string: "ev://new?shared=1")!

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

    /// Writes one share's images, in order. They are written aside and
    /// moved into place whole, so the app never takes half a share.
    @discardableResult
    public func deliver(_ images: [Data], now: Date = .now) throws -> String {
        let fm = FileManager.default
        // milliseconds first, so shares sort oldest first by name.
        let name = String(format: "%013d-", Int64(now.timeIntervalSince1970 * 1000)) + UUID().uuidString
        let staging = root.appending(path: ".staging/\(name)", directoryHint: .isDirectory)
        try fm.createDirectory(at: staging, withIntermediateDirectories: true)
        for (i, data) in images.enumerated() {
            try data.write(to: staging.appending(path: String(format: "%02d", i)), options: .atomic)
        }
        try fm.moveItem(at: staging, to: root.appending(path: name, directoryHint: .isDirectory))
        return name
    }

    /// Takes every share waiting, oldest first, as their images in
    /// order, and removes them: a share is adopted once.
    public func adopt() -> [Data] {
        let fm = FileManager.default
        let shares = (try? fm.contentsOfDirectory(atPath: root.path())) ?? []
        var images: [Data] = []
        for name in shares.sorted() where !name.hasPrefix(".") {
            let folder = root.appending(path: name, directoryHint: .isDirectory)
            let files = (try? fm.contentsOfDirectory(atPath: folder.path())) ?? []
            for file in files.sorted() where !file.hasPrefix(".") {
                if let data = try? Data(contentsOf: folder.appending(path: file)) {
                    images.append(data)
                }
            }
            try? fm.removeItem(at: folder)
        }
        // a share the extension never finished writing, ended mid-way.
        let staging = root.appending(path: ".staging", directoryHint: .isDirectory)
        for name in (try? fm.contentsOfDirectory(atPath: staging.path())) ?? [] {
            let folder = staging.appending(path: name, directoryHint: .isDirectory)
            let made = (try? fm.attributesOfItem(atPath: folder.path())[.creationDate] as? Date) ?? .distantPast
            if made < .now.addingTimeInterval(-3600) {
                try? fm.removeItem(at: folder)
            }
        }
        return images
    }

    /// Whether a share waits, without reading it.
    public var isEmpty: Bool {
        let shares = (try? FileManager.default.contentsOfDirectory(atPath: root.path())) ?? []
        return !shares.contains { !$0.hasPrefix(".") }
    }
}
