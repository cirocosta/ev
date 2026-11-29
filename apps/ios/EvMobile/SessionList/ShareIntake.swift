import EvKit
import Foundation

/// How a New Session page takes pictures shared from another app
/// (#1777). It claims only as many as its draft has room for, prepares
/// them one at a time off the main actor, and holds them while they are
/// in the draft: a file leaves the inbox only when the picture is safe
/// elsewhere, kept by a start or removed by the person. Until then a
/// relaunch, or the page going away, leaves it in the inbox for the
/// next page. Taking a share sends nothing.
@MainActor
final class ShareIntake {
    /// Removes acknowledged files, or records them where they cannot be
    /// removed; a worker's job, as it lists and unlinks. Returns the files
    /// it could do neither for. A test holds it to see what happens
    /// meanwhile.
    typealias Cleanup = @Sendable ([URL]) async -> [URL]

    /// Files some live page holds, so two pages never take the same one.
    private static var claimed: Set<URL> = []
    /// Files being removed: not offered again, whatever page asked for
    /// their removal and whether it is still there.
    private static var removing: Set<URL> = []

    private let inbox: ShareInbox?
    private let cleanup: Cleanup
    private(set) var held: Set<URL> = []
    /// Files this page could not read: left in the inbox, not tried again.
    private var failed: Set<URL> = []

    init(inbox: ShareInbox? = ShareInbox(), cleanup: Cleanup? = nil) {
        self.inbox = inbox
        self.cleanup = cleanup ?? { files in
            await Task.detached { inbox?.acknowledge(files) ?? [] }.value
        }
    }

    isolated deinit {
        Self.claimed.subtract(held)
    }

    /// Pictures waiting that no page holds or failed to read.
    func available() async -> [URL] {
        guard let inbox else { return [] }
        let all = await Task.detached { inbox.waiting() }.value
        let skip = Self.claimed.union(Self.removing).union(failed)
        return all.filter { !skip.contains($0) }
    }

    /// Claims up to `room` waiting pictures for this page, without
    /// reading them: each is read and prepared on its own by `prepare`.
    func claim(room: Int) async -> [URL] {
        guard room > 0 else { return [] }
        let files = await Array(available().prefix(room))
        // the slots are this page's from here, before any await.
        let fresh = files.filter { !Self.isClaimed($0) }
        Self.claimed.formUnion(fresh)
        held.formUnion(fresh)
        return fresh
    }

    /// One claimed picture, read and made ready on a worker: only the
    /// prepared photo comes back, never the original's bytes, so at most
    /// one original is in memory at a time. Nil when it cannot be read.
    nonisolated static func prepare(_ file: URL) async -> Composer.Photo? {
        await Task.detached(priority: .utility) { () async -> Composer.Photo? in
            guard let data = try? Data(contentsOf: file, options: .mappedIfSafe) else { return nil }
            return try? await Composer.prepare(data)
        }.value
    }

    /// A picture could not be made ready: it stays in the inbox, and
    /// this page lets it go.
    func fail(_ file: URL) {
        failed.insert(file)
        release([file])
    }

    /// The pictures are safe elsewhere, or the person removed them. The
    /// files go on a worker; they stay claimed until they are gone, so
    /// no page takes them back meanwhile.
    @discardableResult
    func acknowledge(_ files: [URL]) -> Task<Void, Never> {
        guard !files.isEmpty else { return Task {} }
        release(files)
        return Self.retire(files, cleanup: cleanup)
    }

    /// Files safe elsewhere, whoever held them: marked as being removed
    /// at once, before any wait, then cleaned up on a worker. A recovered
    /// start's files go this way too (#1893).
    @discardableResult
    static func retire(_ files: [URL], cleanup: @escaping Cleanup) -> Task<Void, Never> {
        guard !files.isEmpty else { return Task {} }
        removing.formUnion(files)
        return Task { @MainActor in
            let stuck = await cleanup(files)
            // one neither removed nor recorded stays taken while the app
            // runs: offered again, it could be sent twice.
            removing.subtract(Set(files).subtracting(stuck))
        }
    }

    /// Files a restored start already holds the bytes of: no page takes
    /// them, until the start keeps or drops them.
    func hold(_ files: [URL]) {
        let fresh = files.filter { !Self.isClaimed($0) }
        Self.claimed.formUnion(fresh)
        held.formUnion(fresh)
    }

    private func release(_ files: [URL]) {
        held.subtract(files)
        Self.claimed.subtract(files)
    }

    /// Whether a page holds the file or it is being removed.
    static func isClaimed(_ file: URL) -> Bool {
        claimed.contains(file) || removing.contains(file)
    }
}
