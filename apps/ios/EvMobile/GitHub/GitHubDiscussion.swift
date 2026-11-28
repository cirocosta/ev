import EvKit
import Foundation

/// Page-owned state for conversation comments and top-level reviews only.
/// Ordinary rows come straight from the read; disclosure discovery and
/// preparation run off the main actor and install only while the source
/// they started from is still shown.
struct GitHubDiscussion {
    enum Body: Hashable, Sendable {
        case comment(Int)
        case review(Int)
    }

    struct Work: Equatable {
        let body: Body
        let request: GitHubDescription.Request
        let token: UUID
    }

    struct Candidate: Sendable {
        let body: Body
        let source: String
    }

    /// Bodies whose disclosure structure is not known yet. Each read gets a
    /// new token, so a scan of an earlier read cannot install.
    struct Discovery: Equatable {
        let token: UUID
        let candidates: [Candidate]

        static func == (lhs: Self, rhs: Self) -> Bool {
            lhs.token == rhs.token
        }
    }

    /// A List row: a comment's or review's header, or one block of a split
    /// body. Cells stay small so that changing one body's range copies
    /// little when SwiftUI still holds the previous array; the comment,
    /// review, or block they show is looked up by key.
    enum Cell: Identifiable {
        case header(Body, split: Bool)
        case block(Body, index: Int, path: GitHubDescription.Path)

        struct Key: Hashable {
            let body: Body
            let path: GitHubDescription.Path?
        }

        /// The identity of a comment's or review's first cell: its Jump target.
        static func header(_ body: Body) -> Key {
            Key(body: body, path: nil)
        }

        var body: Body {
            switch self {
            case let .header(body, _), let .block(body, _, _): body
            }
        }

        var id: Key {
            switch self {
            case let .header(body, _): Key(body: body, path: nil)
            case let .block(body, _, path): Key(body: body, path: path)
            }
        }
    }

    private struct Scan {
        let source: String
        /// Nil when the body has no disclosure and renders as one row.
        let rows: [GitHubMarkdownRow]?
    }

    private var detail: GitHub.Detail?
    private var comments: [Int: GitHub.Comment] = [:]
    private var reviews: [Int: GitHub.Review] = [:]
    private var page: GitHubDescription.Owner?
    private var scans: [Body: Scan] = [:]
    private(set) var discovery: Discovery?
    private(set) var commentCells: [Cell] = []
    private(set) var reviewCells: [Cell] = []
    private var blocks: [Body: [GitHubDescription.Row]] = [:]

    private var expansions: [Body: GitHubDescription] = [:]
    private(set) var work: Work?
    private var requests: [Body: GitHubDescription.Request] = [:]
    private var order: [Body: Int] = [:]

    /// Shows a read at once. Bodies whose source is unchanged keep their
    /// rows and open sections; the rest wait for `discovery`.
    mutating func show(_ detail: GitHub.Detail?, page: GitHubDescription.Owner) {
        guard let detail else {
            self = GitHubDiscussion()
            return
        }
        if self.page != page {
            self.page = page
            scans.removeAll()
            expansions.removeAll()
            work = nil
        }
        self.detail = detail
        comments = Dictionary(detail.comments.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        reviews = Dictionary((detail.reviews ?? []).map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var current: [Body: String] = [:]
        var candidates: [Candidate] = []
        order.removeAll(keepingCapacity: true)
        for (body, source) in Self.sources(detail) {
            current[body] = source
            order[body] = order[body] ?? order.count
            if let scan = scans[body], scan.source == source {
                continue
            }
            scans[body] = nil
            candidates.append(Candidate(body: body, source: source))
        }
        scans = scans.filter { current[$0.key] != nil }
        discovery = candidates.isEmpty ? nil : Discovery(token: UUID(), candidates: candidates)
        reconcile()
    }

    /// Installs a scan only for the read it started from.
    @discardableResult
    mutating func adopt(_ found: [Body: [GitHubMarkdownRow]?], for result: Discovery) -> Bool {
        guard discovery == result, let detail else { return false }
        let current = Dictionary(Self.sources(detail), uniquingKeysWith: { first, _ in first })
        for candidate in result.candidates {
            guard let rows = found[candidate.body], current[candidate.body] == candidate.source else { continue }
            scans[candidate.body] = Scan(source: candidate.source, rows: rows)
        }
        discovery = nil
        reconcile()
        return true
    }

    @concurrent
    nonisolated static func discover(
        _ candidates: [Candidate],
        parseRoot: @Sendable (String?) -> [GitHubMarkdownRow] = GitHubDescription.rootRows
    ) async -> [Body: [GitHubMarkdownRow]?] {
        var found: [Body: [GitHubMarkdownRow]?] = [:]
        for candidate in candidates {
            guard !Task.isCancelled else { return [:] }
            guard candidate.source.range(of: "<details", options: .caseInsensitive) != nil else {
                found[candidate.body] = .some(nil)
                continue
            }
            let rows = parseRoot(candidate.source)
            let disclosed = rows.contains {
                if case .disclosure = $0.block {
                    true
                } else {
                    false
                }
            }
            found[candidate.body] = .some(disclosed ? rows : nil)
        }
        return found
    }

    func comment(_ id: Int) -> GitHub.Comment? {
        comments[id]
    }

    func review(_ id: Int) -> GitHub.Review? {
        reviews[id]
    }

    func block(_ body: Body, at index: Int) -> GitHubDescription.Row? {
        guard let rows = blocks[body], rows.indices.contains(index) else { return nil }
        return rows[index]
    }

    /// The text and preview revision a split row's photos belong to.
    func source(of body: Body) -> (text: String, revision: String?)? {
        switch body {
        case let .comment(id): comments[id].map { ($0.body, $0.previewRevision) }
        case let .review(id): reviews[id].map { ($0.visibleBody ?? "", $0.previewRevision) }
        }
    }

    func rows(for body: Body, page: GitHubDescription.Owner) -> [GitHubDescription.Row]? {
        guard self.page == page, let root = scans[body]?.rows else { return nil }
        return expansions[body]?.project(root, owner: page).rows
    }

    mutating func toggle(_ path: GitHubDescription.Path, body: Body, page: GitHubDescription.Owner) {
        guard let row = rows(for: body, page: page)?.first(where: { $0.id == path }),
              let expanded = row.expanded else { return }
        expansions[body]?.toggle(path, owner: page, expanded: expanded)
        updateCells(for: body)
        // the section just opened goes ahead of earlier or default-open
        // work; that work stays requested and starts again afterwards.
        if !expanded, let request = requests[body], work?.body != body {
            work = Work(body: body, request: request, token: UUID())
        }
        schedule()
    }

    @discardableResult
    mutating func install(_ rows: [GitHubMarkdownRow], for result: Work) -> Bool {
        guard work == result, requests[result.body] == result.request else { return false }
        expansions[result.body]?.install(rows, for: result.request)
        work = nil
        updateCells(for: result.body)
        schedule()
        return true
    }

    private static func sources(_ detail: GitHub.Detail) -> [(Body, String)] {
        detail.comments.map { (.comment($0.id), $0.body) }
            + (detail.reviews ?? []).map { (.review($0.id), $0.visibleBody ?? "") }
    }

    private mutating func reconcile() {
        guard let page else { return }
        // a body edited since the last scan keeps its open sections until
        // discovery says whether they still exist.
        let pending = Set(discovery?.candidates.map(\.body) ?? [])
        expansions = expansions.filter { scans[$0.key]?.rows != nil || pending.contains($0.key) }
        requests.removeAll(keepingCapacity: true)
        for (body, scan) in scans {
            guard let rows = scan.rows else { continue }
            expansions[body, default: GitHubDescription()].reconcileRoot(rows, owner: page)
            requests[body] = projection(for: body)?.pending
        }
        rebuildCells()
        schedule()
    }

    private mutating func rebuildCells() {
        guard let detail, let page else { return }
        blocks.removeAll(keepingCapacity: true)
        func cells(_ body: Body) -> [Cell] {
            guard let rows = rows(for: body, page: page) else { return [.header(body, split: false)] }
            blocks[body] = rows
            return [.header(body, split: true)] + Self.cells(body, rows)
        }
        commentCells = detail.comments.flatMap { cells(.comment($0.id)) }
        reviewCells = (detail.reviews ?? []).flatMap { cells(.review($0.id)) }
    }

    private static func cells(_ body: Body, _ rows: [GitHubDescription.Row]) -> [Cell] {
        rows.enumerated().map { .block(body, index: $0.offset, path: $0.element.id) }
    }

    private func projection(for body: Body) -> (rows: [GitHubDescription.Row], pending: GitHubDescription.Request?)? {
        guard let page, let root = scans[body]?.rows else { return nil }
        return expansions[body]?.project(root, owner: page)
    }

    private mutating func updateCells(for body: Body) {
        guard let projection = projection(for: body) else { return }
        requests[body] = projection.pending
        blocks[body] = projection.rows
        switch body {
        case .comment: Self.replaceBlocks(in: &commentCells, for: body, with: projection.rows)
        case .review: Self.replaceBlocks(in: &reviewCells, for: body, with: projection.rows)
        }
    }

    private static func replaceBlocks(in cells: inout [Cell], for body: Body, with rows: [GitHubDescription.Row]) {
        guard let header = cells.firstIndex(where: {
            if case .header(body, _) = $0 {
                true
            } else {
                false
            }
        }) else { return }
        let start = header + 1
        var end = start
        while end < cells.endIndex, case .block(body, _, _) = cells[end] {
            end += 1
        }
        cells.replaceSubrange(start ..< end, with: Self.cells(body, rows))
    }

    /// One preparation at a time, in reading order.
    private mutating func schedule() {
        if let work, requests[work.body] == work.request {
            return
        }
        let next = requests.min { (order[$0.key] ?? .max) < (order[$1.key] ?? .max) }
        work = next.map { Work(body: $0.key, request: $0.value, token: UUID()) }
    }
}
