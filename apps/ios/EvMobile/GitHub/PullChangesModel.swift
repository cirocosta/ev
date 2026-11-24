import EvKit
import Foundation
import Observation

/// A pull request's diff as it loads: pages of files pinned to the head
/// and base of the first, their patches parsed off the main actor, and
/// the review threads placed by line only when they were read at the same
/// pair. A refresh starts a new generation: work of an older one changes
/// nothing. A page or a discussion read at another pair stops the page at
/// a reload, rather than mixing revisions.
@MainActor @Observable
final class PullChangesModel {
    /// Where a thread sits in a file.
    struct Place: Hashable {
        let side: String
        let line: Int
    }

    private(set) var files: [GitHub.PullFile] = []
    private(set) var rows: [String: [Diff.Row]] = [:]
    /// Each file's threads by place, built once per discussion read.
    private(set) var threads: [String: [Place: [GitHub.Thread]]] = [:]
    private(set) var first: GitHub.PullFiles?
    private(set) var next: Int?
    private(set) var loaded = false
    private(set) var error: String?
    /// The pull request moved on while it was read: pages of different
    /// revisions are not mixed; the person reloads from the first.
    private(set) var stale = false
    /// The discussion was read at another revision than the files: its
    /// threads are not placed under lines they may not be about.
    private(set) var threadsHidden = false

    @ObservationIgnored private var generation = 0
    @ObservationIgnored private let page: @Sendable (Int) async throws -> GitHub.PullFiles
    @ObservationIgnored private let detail: @Sendable () async throws -> GitHub.Detail

    init(
        page: @escaping @Sendable (Int) async throws -> GitHub.PullFiles,
        detail: @escaping @Sendable () async throws -> GitHub.Detail
    ) {
        self.page = page
        self.detail = detail
    }

    convenience init(client: EvClient, repository: GitHub.Repository, number: Int) {
        self.init(
            page: { try await client.githubPullFiles(repository, pull: number, page: $0) },
            detail: { try await client.githubDetail(repository, kind: .pull, number: number) }
        )
    }

    func load() async {
        generation += 1
        let asked = generation
        do {
            async let firstPage = page(1)
            async let discussion = detail()
            let got = try await firstPage
            guard asked == generation else { return }
            // a new pair takes the old one's threads with it: they were
            // placed for lines of another revision.
            if first?.headSha != got.headSha || first?.baseSha != got.baseSha {
                threads = [:]
                threadsHidden = false
            }
            first = got
            files = got.items
            next = got.next
            rows = [:]
            stale = false
            error = nil
            await parse(got.items, generation: asked)
            await place(try? discussion, generation: asked)
        } catch {
            guard asked == generation else { return }
            self.error = error.localizedDescription
        }
        loaded = true
    }

    /// The next page, if it was read at the first page's pair.
    func more() async {
        guard let number = next, let pinned = first, !stale else { return }
        let asked = generation
        next = nil
        do {
            let got = try await page(number)
            guard asked == generation else { return }
            guard got.headSha == pinned.headSha, got.baseSha == pinned.baseSha else {
                stale = true
                return
            }
            let known = Set(files.map(\.id))
            let fresh = got.items.filter { !known.contains($0.id) }
            files += fresh
            next = got.next
            await parse(fresh, generation: asked)
        } catch let error as EvError where error.status == 409 {
            guard asked == generation else { return }
            stale = true
        } catch {
            guard asked == generation else { return }
            next = number
        }
    }

    /// The discussion again, after a comment was written.
    func reloadThreads() async {
        let asked = generation
        await place(try? detail(), generation: asked)
    }

    /// Places threads by line only when the discussion was read at the
    /// same head and base as the files on screen.
    private func place(_ discussion: GitHub.Detail?, generation asked: Int) {
        guard asked == generation, let discussion, let pinned = first else { return }
        // both pins must match: an unknown base is no evidence of one.
        guard discussion.item.head?.sha == pinned.headSha, discussion.item.base?.sha == pinned.baseSha else {
            threadsHidden = true
            threads = [:]
            return
        }
        threadsHidden = false
        threads = Self.index(discussion.threads ?? [])
    }

    /// Each file's current threads by side and line.
    nonisolated static func index(_ threads: [GitHub.Thread]) -> [String: [Place: [GitHub.Thread]]] {
        var index: [String: [Place: [GitHub.Thread]]] = [:]
        for thread in threads where !thread.outdated {
            guard let path = thread.path, let line = thread.line else { continue }
            index[path, default: [:]][Place(side: thread.side ?? "RIGHT", line: line), default: []].append(thread)
        }
        return index
    }

    private func parse(_ files: [GitHub.PullFile], generation asked: Int) async {
        let parsed = await Task.detached(priority: .userInitiated) {
            files.compactMap { file in file.patch.map { (file.id, Diff.rows($0)) } }
        }.value
        guard asked == generation else { return }
        for (id, lines) in parsed {
            rows[id] = lines
        }
    }
}
