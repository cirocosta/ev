import EvKit
import Foundation

/// How a New Session page takes pictures shared from another app
/// (#1777). It reads only as many as its draft has room for, and holds
/// them while they are in the draft: a file leaves the inbox only when
/// the picture is safe elsewhere, kept by a start or removed by the
/// person. Until then a relaunch, or the page going away, leaves it in
/// the inbox for the next page. Taking a share sends nothing.
@MainActor
final class ShareIntake {
    /// Files some live page holds, so two pages never take the same one.
    private static var claimed: Set<URL> = []

    private let inbox: ShareInbox?
    private(set) var held: Set<URL> = []
    /// Files this page could not read: left in the inbox, not tried again.
    private var failed: Set<URL> = []

    init(inbox: ShareInbox? = ShareInbox()) {
        self.inbox = inbox
    }

    isolated deinit {
        Self.claimed.subtract(held)
    }

    /// Pictures waiting that no page holds or failed to read.
    func available() async -> [URL] {
        guard let inbox else { return [] }
        let all = await Task.detached { inbox.waiting() }.value
        let skip = Self.claimed.union(failed)
        return all.filter { !skip.contains($0) }
    }

    /// Up to `room` waiting pictures, claimed before they are read, with
    /// their bytes; nil bytes for one that could not be read, which stays
    /// in the inbox.
    func take(room: Int) async -> [(file: URL, data: Data?)] {
        guard room > 0 else { return [] }
        let files = await Array(available().prefix(room))
        // the slots are this page's from here, before any await.
        let fresh = files.filter { !Self.claimed.contains($0) }
        Self.claimed.formUnion(fresh)
        held.formUnion(fresh)
        var taken: [(URL, Data?)] = []
        for file in fresh {
            let data = await Task.detached { try? Data(contentsOf: file) }.value
            taken.append((file, data))
        }
        return taken
    }

    /// A picture could not be made ready: it stays in the inbox, and
    /// this page lets it go.
    func fail(_ file: URL) {
        failed.insert(file)
        release([file])
    }

    /// The pictures are safe elsewhere, or the person removed them.
    func acknowledge(_ files: [URL]) {
        guard !files.isEmpty else { return }
        release(files)
        inbox?.acknowledge(files)
    }

    private func release(_ files: [URL]) {
        held.subtract(files)
        Self.claimed.subtract(files)
    }

    /// Whether a page holds the file; for a test.
    static func isClaimed(_ file: URL) -> Bool {
        claimed.contains(file)
    }
}
