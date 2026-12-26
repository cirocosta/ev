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
    struct Place: Hashable, Sendable {
        let side: String
        let line: Int
    }

    struct ThreadPreview: Identifiable, Sendable {
        struct Comment: Identifiable, Sendable {
            let id: Int
            let author: String
            let text: AttributedString
            let previewRevision: String?

            init(_ comment: GitHub.Comment) {
                id = comment.id
                previewRevision = comment.previewRevision
                author = comment.author?.login ?? "someone"
                text = GitHubImageAsset.diffExcerpt(comment.body)
            }
        }

        let id: Int
        let root: Comment?
        let replies: [Comment]
        let omittedReplies: Int
        let resolved: Bool
        let resolutionTarget: GitHub.ResolutionTarget?

        init(_ thread: GitHub.Thread) {
            id = thread.id
            root = thread.comments.first.map(Comment.init)
            replies = thread.comments.dropFirst().suffix(2).map(Comment.init)
            omittedReplies = max(0, thread.comments.count - 3)
            resolved = thread.resolved == true
            resolutionTarget = thread.resolutionTarget
        }
    }

    typealias ThreadIndex = [String: [Place: [ThreadPreview]]]

    private(set) var files: [GitHub.PullFile] = []
    private(set) var rows: [String: [Diff.Row]] = [:]
    /// Each file's threads by place, built once per discussion read.
    private(set) var threads: ThreadIndex = [:]
    private(set) var first: GitHub.PullFiles?
    private(set) var next: Int?
    private(set) var nextPageFailed = false
    private(set) var loaded = false
    private(set) var error: ErrorText?
    /// The pull request moved on while it was read: pages of different
    /// revisions are not mixed; the person reloads from the first.
    private(set) var stale = false
    /// Why the threads are not placed under lines they may not be about;
    /// nil while they are placed, or not read yet.
    private(set) var threadsHidden: HiddenThreads?

    enum HiddenThreads {
        /// The discussion was read at another revision than the files, or
        /// the pull request moved while it was read: a reload can fix it.
        case moved
        /// The server does not say which revision it read the discussion
        /// at: the threads stay on the conversation page.
        case unchecked
    }

    @ObservationIgnored private var generation = 0
    /// The load whose threads may be placed: the newest, unless it failed
    /// while an older one's page was still being prepared, which then
    /// commits and is the newest on screen (#1905).
    @ObservationIgnored private var placing = 0
    /// The load whose page is on screen, which a failed refresh hands
    /// placement back to: not the last load tried, which may still be
    /// waiting for its first page (#1905 review).
    @ObservationIgnored private var committed = 0
    /// A refresh's first page is on its way: the next page waits, as the
    /// one shown may be about to go.
    private(set) var refreshing = false
    /// Which first page the files on screen came from: a page asked for
    /// under another lands nowhere, whatever request it rode on (#1498).
    private var snapshot = 0
    @ObservationIgnored private var pagingSnapshot: Int?
    /// The newest load whose first page arrived, and its rows being
    /// prepared: one job at a time, asked to stop when a newer page
    /// arrives, and adopted only while it is still the newest (#1905).
    @ObservationIgnored private var disclosed = 0
    @ObservationIgnored private var preparing: Task<[(String, [Diff.Row])], Never>?
    /// The pair of a first page still being prepared, when it is not the
    /// pair on screen: lines on screen take no comment meanwhile, as
    /// they are known to be of an older revision. Kept through a failed
    /// refresh; only a committed page clears it.
    private var pending: Pair?
    /// Discussion reads in the order they were sent, from a load or after
    /// a comment, and the newest whose answer is on screen: two reads at
    /// the same pair cannot be told apart by their answers, so an older
    /// one that returns late changes nothing (#1482).
    @ObservationIgnored private var reads = 0
    @ObservationIgnored private var shown = 0
    @ObservationIgnored private let page: @Sendable (Int) async throws -> GitHub.PullFiles
    @ObservationIgnored private let detail: @Sendable () async throws -> GitHub.Detail
    /// Parses patches into rows off the main actor; tests hold it.
    @ObservationIgnored private let prepare: @Sendable ([GitHub.PullFile]) async -> [(String, [Diff.Row])]
    @ObservationIgnored private let prepareThreads: @Sendable ([GitHub.Thread]) async -> ThreadIndex

    init(
        page: @escaping @Sendable (Int) async throws -> GitHub.PullFiles,
        detail: @escaping @Sendable () async throws -> GitHub.Detail,
        prepare: @escaping @Sendable ([GitHub.PullFile]) async -> [(String, [Diff.Row])] = { files in
            let job = Task.detached(priority: .userInitiated) {
                var rows: [(String, [Diff.Row])] = []
                for file in files {
                    // a retired page's parse stops at the next file.
                    if Task.isCancelled {
                        return rows
                    }
                    if let patch = file.patch {
                        rows.append((file.id, Diff.rows(patch)))
                    }
                }
                return rows
            }
            return await withTaskCancellationHandler { await job.value } onCancel: { job.cancel() }
        },
        prepareThreads: @escaping @Sendable ([GitHub.Thread]) async -> ThreadIndex = { threads in
            await PullChangesModel.index(threads)
        }
    ) {
        self.page = page
        self.detail = detail
        self.prepare = prepare
        self.prepareThreads = prepareThreads
    }

    var shared: PullDiscussion?
    private(set) var placedReceipt: Int?
    private var placedGeneration: Int?
    private(set) var imageViewer: String?
    private var previewRead = 0
    private(set) var previewRevisions: [Int: String] = [:]

    var placementTicket: Int? {
        guard placedReceipt == shared?.eligibleRevision else { return nil }
        return structuralPlacementTicket
    }

    var structuralPlacementTicket: Int? {
        guard !stale, !refreshing, threadsHidden == nil, placedGeneration == placing,
              let placedReceipt, placedReceipt == shared?.receipt else { return nil }
        return shown
    }

    convenience init(client: EvClient, repository: GitHub.Repository, number: Int, shared: PullDiscussion? = nil) {
        self.init(
            page: { try await client.githubPullFiles(repository, pull: number, page: $0) },
            detail: { try await client.githubDetail(repository, kind: .pull, number: number) }
        )
        self.shared = shared
    }
}

/// file loading and pagination.
extension PullChangesModel {
    func open() async {
        if !loaded, !refreshing {
            await load(refreshDiscussion: false)
        }
    }

    /// The head after a fresh first page and its rows. The review sheet
    /// waits for Changes, not for the discussion that follows them.
    func refreshReviewHead() async -> String? {
        let before = snapshot
        await loadChanges(refreshDiscussion: true)
        return snapshot == before + 1 && error == nil && !stale && !refreshing ? first?.headSha : nil
    }

    func load(refreshDiscussion: Bool = true) async {
        guard let discussion = await loadChanges(refreshDiscussion: refreshDiscussion) else { return }
        await withTaskCancellationHandler { await discussion.value } onCancel: { discussion.cancel() }
    }

    /// Commits the first page and its rows, then returns the separately
    /// cancellable work that places this load's discussion. That work
    /// keeps the generation and head/base checks of `place`.
    @discardableResult
    private func loadChanges(refreshDiscussion: Bool) async -> Task<Void, Never>? {
        generation += 1
        let asked = generation
        placing = asked
        refreshing = true
        defer {
            if asked == generation {
                refreshing = false
            }
        }
        reads += 1
        let order = reads
        let discussion = Task { try await discussionForLoad(refresh: refreshDiscussion) }
        do {
            let got = try await withTaskCancellationHandler { try await page(1) } onCancel: { discussion.cancel() }
            guard asked == generation, let parsed = await prepared(got, asked: asked) else {
                discussion.cancel()
                return nil
            }
            commitFirstPage(got, parsed: parsed, asked: asked)
            return Task { [weak self] in
                let read: Result<GitHub.Detail, any Error>
                do {
                    let detail = try await withTaskCancellationHandler {
                        try await discussion.value
                    } onCancel: { discussion.cancel() }
                    guard let detail else {
                        if let self, asked == placing {
                            await projectShared()
                        }
                        return
                    }
                    read = .success(detail)
                } catch {
                    read = .failure(error)
                }
                await self?.place(read, generation: asked, order: order)
            }
        } catch {
            discussion.cancel()
            failed(error, asked: asked)
            return nil
        }
    }

    private func commitFirstPage(_ got: GitHub.PullFiles, parsed: [(String, [Diff.Row])], asked: Int) {
        // a new pair takes the old one's threads with it: they were
        // placed for lines of another revision.
        if first?.headSha != got.headSha || first?.baseSha != got.baseSha {
            threads = [:]
            threadsHidden = nil
            // what was shown was for the old pair: this load's own
            // read, older than a reload sent meanwhile, may place.
            shown = 0
            // and so were its preview revisions; an older read for the
            // new pair must not be refused for the old pair's order.
            previewRead = 0
        }
        snapshot += 1
        committed = asked
        first = got
        loaded = true
        files = got.items
        next = got.next
        nextPageFailed = false
        rows = Dictionary(parsed) { _, last in last }
        pending = nil
        stale = false
        error = nil
        if asked == generation {
            // the files and their rows are in: paging need not wait
            // for the discussion, a read of its own.
            refreshing = false
        }
    }

    /// A first page that failed. A load given up on says nothing, and
    /// leaves the page as it was, its placement included.
    private func failed(_ error: any Error, asked: Int) {
        guard asked == generation else { return }
        // an older page still being prepared commits after this; else the
        // page shown keeps its placement (#1905 review).
        let placeable = disclosed < asked && preparing != nil ? disclosed : committed
        guard let text = ErrorText(error) else {
            placing = placeable
            return
        }
        if (error as? EvError)?.status == 409 {
            // the server refused the newest read: the pair on screen, and
            // any older page still being prepared, are gone. The rows stay
            // readable; nothing more is read or written against them until
            // a page of the new pair commits.
            preparing?.cancel()
            preparing = nil
            disclosed = asked
            stale = true
        } else {
            placing = placeable
        }
        self.error = text
        loaded = true
    }

    /// The rows of load `asked`'s first page, prepared before anything
    /// is shown: the diff on screen stays readable meanwhile, and is
    /// replaced whole. This page is the newest known, so an older one
    /// still preparing stops, and a line of the diff on screen takes no
    /// comment while it is of another pair than this. Nil when a newer
    /// page arrived meanwhile or the load was given up on (#1905).
    private func prepared(_ got: GitHub.PullFiles, asked: Int) async -> [(String, [Diff.Row])]? {
        preparing?.cancel()
        disclosed = asked
        let pair = Pair(head: got.headSha, base: got.baseSha)
        if pair != currentPair {
            pending = pair
        }
        let job = Task { [prepare] in await prepare(got.items) }
        preparing = job
        let parsed = await withTaskCancellationHandler { await job.value } onCancel: { job.cancel() }
        guard disclosed == asked, !Task.isCancelled else { return nil }
        preparing = nil
        return parsed
    }

    struct PageTicket: Equatable {
        let snapshot: Int
        let number: Int
    }

    var pageTicket: PageTicket? {
        guard let next, !stale, !refreshing, !nextPageFailed else { return nil }
        return PageTicket(snapshot: snapshot, number: next)
    }

    func requestNextPage(_ ticket: PageTicket) {
        // the footer can disappear briefly during a refresh or scroll.
        Task { await more(ticket) }
    }

    /// The next page, if it was read at the first page's pair.
    func more(_ expected: PageTicket? = nil) async {
        guard let ticket = pageTicket, expected == nil || expected == ticket,
              let pinned = first, pagingSnapshot != ticket.snapshot else { return }
        let committed = ticket.snapshot
        // keep the footer that owns this task visible during its request.
        pagingSnapshot = committed
        defer {
            if pagingSnapshot == committed {
                pagingSnapshot = nil
            }
        }
        do {
            let got = try await page(ticket.number)
            try Task.checkCancellation()
            // checked before any work: a page of a retired first page is
            // neither appended nor parsed.
            guard committed == snapshot, !stale else { return }
            guard got.headSha == pinned.headSha, got.baseSha == pinned.baseSha else {
                next = nil
                stale = true
                return
            }
            let known = Set(files.map(\.id))
            let fresh = got.items.filter { !known.contains($0.id) }
            await parse(fresh) { [weak self] in
                self?.snapshot == committed && self?.stale == false && !Task.isCancelled
            }
            guard committed == snapshot, !stale, !Task.isCancelled else { return }
            files += fresh
            next = got.next
        } catch let error as EvError where error.status == 409 {
            guard committed == snapshot, !Task.isCancelled else { return }
            next = nil
            stale = true
        } catch {
            guard committed == snapshot, !Task.isCancelled, ErrorText(error) != nil else { return }
            nextPageFailed = true
        }
    }

    func retryNextPage() {
        nextPageFailed = false
        if let ticket = pageTicket {
            requestNextPage(ticket)
        }
    }

    /// Parses `files`' patches off the main actor; published only while
    /// `current` still holds.
    private func parse(_ files: [GitHub.PullFile], current: () -> Bool) async {
        let parsed = await prepare(files)
        guard current() else { return }
        // one change to the rows, not one per file.
        rows.merge(parsed) { _, new in new }
    }
}

/// discussion placement and review anchors.
extension PullChangesModel {
    /// Where a review comment on `row` of `path` goes: an added or
    /// unchanged line by its new number on the right, a removed one by its
    /// old number on the left, on the head and base the diff was read at.
    /// Nil for a line that takes none, a hunk header or a note, and once
    /// the pull request moved on.
    func anchor(for row: Diff.Row, path: String) -> GitHub.Anchor? {
        guard let pinned = first, !stale, pending == nil else { return nil }
        let at = { (side: String, line: Int) in
            GitHub.Anchor(path: path, side: side, line: line, commit: pinned.headSha, base: pinned.baseSha)
        }
        return switch row.kind {
        case .removed: row.old.map { at("LEFT", $0) }
        case .added, .context: row.new.map { at("RIGHT", $0) }
        default: nil
        }
    }

    /// Whether a line chosen earlier still takes a comment: the diff on
    /// screen is of the same head and base, and has not moved on since. A
    /// line chosen before a refresh would otherwise be written about on
    /// the replacement's line of the same number.
    func holds(_ anchor: GitHub.Anchor) -> Bool {
        guard let pinned = first, !stale, pending == nil else { return false }
        return anchor.commit == pinned.headSha && anchor.base == pinned.baseSha
    }

    /// The discussion again, after a comment was written.
    private func discussionForLoad(refresh: Bool) async throws -> GitHub.Detail? {
        if let shared {
            if refresh {
                await shared.refresh()
            } else {
                await shared.open()
            }
            return nil
        }
        return try await detail()
    }

    func projectShared() async {
        guard let shared else { return }
        if shared.placementInvalidated, currentPair != nil {
            reads += 1
            hide(.moved, order: reads)
            return
        }
        guard let revision = shared.receipt, let detail = shared.shown.value else { return }
        reads += 1
        await place(.success(detail), generation: placing, order: reads, receipt: revision)
    }

    func reloadThreads() async {
        if let shared {
            await shared.refresh(afterWrite: true)
            await projectShared()
            return
        }
        let asked = placing
        // for the pair on screen now: a refresh may be about to show
        // another while this read is on its way.
        guard let pair = currentPair else { return }
        reads += 1
        let order = reads
        let read: Result<GitHub.Detail, any Error>
        do {
            read = try await .success(detail())
        } catch {
            read = .failure(error)
        }
        await place(read, generation: asked, order: order, pair: pair)
    }

    private struct Pair: Equatable {
        let head: String?
        let base: String?
    }

    private var currentPair: Pair? {
        first.map { Pair(head: $0.headSha, base: $0.baseSha) }
    }

    /// Places threads by line only when the server checked the discussion
    /// against the same head and base as the files on screen. The pull
    /// request's own head and base are not that check: they were read
    /// before the discussion was.
    private func place(
        _ read: Result<GitHub.Detail, any Error>, generation asked: Int, order: Int, pair: Pair? = nil,
        receipt: Int? = nil
    ) async {
        guard !Task.isCancelled, asked == placing, order > shown,
              let pinned = currentPair, pair == nil || pair == pinned
        else { return }
        switch read {
        case let .failure(error):
            // the last result remains visible after a transient failure.
            if (error as? EvError)?.status == 409 {
                hide(.moved, order: order)
            }
        case let .success(discussion):
            guard let head = discussion.headSha, let base = discussion.baseSha else {
                return hide(.unchecked, order: order)
            }
            guard Pair(head: head, base: base) == pinned else { return hide(.moved, order: order) }
            guard order >= previewRead else { return }
            previewRead = order
            let revisions = (discussion.threads ?? []).flatMap(\.comments).reduce(into: [Int: String]()) {
                $0[$1.id] = $1.previewRevision
            }
            previewRevisions = revisions
            if imageViewer != discussion.previewGeneration {
                imageViewer = nil
            }
            let prepared = await prepareThreads(discussion.threads ?? [])
            guard !Task.isCancelled, asked == placing, order > shown, pinned == currentPair,
                  receipt == nil || receipt == shared?.receipt else { return }
            placedReceipt = receipt
            placedGeneration = asked
            shown = order
            threadsHidden = nil
            if previewRead == order {
                imageViewer = discussion.previewGeneration
            }
            threads = prepared
        }
    }

    private func hide(_ why: HiddenThreads, order: Int) {
        shown = order
        threadsHidden = why
        threads = [:]
    }

    /// Each file's current threads by side and line.
    @concurrent nonisolated static func index(_ threads: [GitHub.Thread]) async -> ThreadIndex {
        var index: ThreadIndex = [:]
        for thread in threads where !thread.outdated {
            if Task.isCancelled {
                return [:]
            }
            guard let path = thread.path, let line = thread.line else { continue }
            index[path, default: [:]][Place(side: thread.side ?? "RIGHT", line: line), default: []]
                .append(ThreadPreview(thread))
        }
        return index
    }
}
