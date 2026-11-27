#if DEBUG
    import EvKit
    import SwiftUI

    /// The warm open pull request list (#1514), the real page fed by
    /// scripted answers: cached rows while GitHub is checked, a failed
    /// check that keeps them, a cold read that is loading and not empty,
    /// a truly empty repository, a cold read that outlasted its retries,
    /// and a long list checked while scrolled.
    struct WarmPullsGallery: View {
        /// Named as the gallery's sections are.
        enum Part: String {
            case checking = "github-warm", failed = "github-warm-failed", loading = "github-warm-loading"
            case empty = "github-warm-empty", spent = "github-warm-spent", scroll = "github-warm-scroll"
            case more = "github-warm-more"
            case scrollMetadata = "github-warm-scroll-metadata"
        }

        let part: Part

        init?(section: String) {
            guard let part = Part(rawValue: section) else { return nil }
            self.part = part
        }

        private static let server = URL(string: "http://gallery.test:7448")!
        private static let client = EvClient(endpoint: Endpoint(baseURL: server, token: ""))

        var body: some View {
            VStack(alignment: .leading, spacing: Space.tight) {
                Text(title.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(Theme.faint)
                NavigationStack {
                    ItemListPage(
                        client: Self.client, server: Self.server,
                        repository: GitHub.Repository(owner: "cirocosta", name: "ev"), kind: .pull,
                        read: { await Self.read($0, part) }
                    )
                    .environment(\.githubCapabilities, [.warmPulls])
                }
                .frame(height: part == .scroll || part == .scrollMetadata ? 620 : 520)
                .clipShape(.rect(cornerRadius: Radius.card))
                .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
            }
        }

        private var title: String {
            switch part {
            case .checking: "Cached rows, GitHub being checked"
            case .failed: "The check failed: rows kept, retry"
            case .loading: "Cold: loading, not empty"
            case .empty: "Checked, and truly empty"
            case .spent: "Cold, still loading after the retries"
            case .scroll: "An unchanged check while scrolled"
            case .scrollMetadata: "An updated pull request while scrolled"
            case .more: "Fresh rows, more unknown: Load More"
            }
        }

        private static let titles = [
            "server: keep a warm GitHub pull request list", "ios: queue a missed steer",
            "ios: show warm pull request freshness", "specs: model iOS session protocols",
            "server: take row spans out of hint admission", "ios: scan journal lines without repeated slices",
        ]

        private static func rows(_ count: Int, from top: Int = 1660) -> [GitHub.Item] {
            (0 ..< count).map { index in
                let number = top - index
                var item = GitHub.Item(
                    id: number, number: number, kind: .pull, title: titles[index % titles.count], state: "open"
                )
                item.updatedAt = Date(timeIntervalSinceNow: -Double((index + 1) * 3600)).formatted(.iso8601)
                return item
            }
        }

        private static func page(
            _ items: [GitHub.Item], _ source: String, ago: TimeInterval? = 120, stale: Bool = false,
            checking: Bool = false, page: Int = 1, next: Int? = nil
        ) -> GitHub.Page {
            let at = ago.map { Date(timeIntervalSinceNow: -$0).formatted(.iso8601) }
            return GitHub.Page(
                repository: "cirocosta/ev", kind: .pull, state: "open", page: page, next: next, items: items,
                source: source, fetchedAt: at, revision: source == "loading" ? nil : "r1", stale: stale,
                checking: checking, paging: next == nil && page == 1 ? nil : "g1"
            )
        }

        /// Waits for good: the gallery leaves it to be cancelled.
        private static func held() async -> Result<GitHub.Page, Error>? {
            try? await Task.sleep(for: .seconds(3600))
            return nil
        }

        private static func read(_ ticket: GitHub.ListTicket, _ part: Part) async -> Result<GitHub.Page, Error>? {
            try? await Task.sleep(for: ticket.delay)
            guard !Task.isCancelled else { return nil }
            let loading = page([], "loading", ago: nil, checking: true)
            switch part {
            case .checking:
                return ticket.refresh ? await held() : .success(page(rows(4), "warm", checking: true))
            case .failed:
                guard ticket.refresh else { return .success(page(rows(4), "warm", checking: true)) }
                return .failure(EvError(status: 503, code: "unavailable", message: "GitHub did not answer"))
            case .loading:
                return ticket.refresh ? await held() : .success(loading)
            case .empty:
                return .success(page([], "live", ago: 5))
            case .spent:
                return .success(loading)
            case .more:
                if ticket.cursor > 1 {
                    return .success(page(rows(4, from: 1656), "live", page: 2))
                }
                // an older server: no has_more, so Load More is asked for.
                return .success(ticket.refresh ? page(rows(4), "live", ago: 0, next: 2) : page(rows(4), "warm"))
            case .scroll, .scrollMetadata:
                return await scrollPage(ticket, part)
            }
        }

        private static func scrollPage(_ ticket: GitHub.ListTicket, _ part: Part) async
            -> Result<GitHub.Page, Error>?
        {
            let change = ProcessInfo.processInfo.environment["EV_GALLERY_WARM_SCROLL_CHANGE"]
            var items = rows(30)
            if let change {
                items[0].title = "Review"
                items[1].title = "Keep my place"
                items[2].title = "Draft"
            }
            guard ticket.refresh else { return .success(page(items, "warm", ago: 480, stale: true)) }
            try? await Task.sleep(for: .seconds(change == nil ? 15 : 22))
            guard !Task.isCancelled else { return nil }
            if change == "wrap" {
                items[0].title = "Review this much longer pull request title that takes several extra lines to read"
            }
            if change == "count" {
                items[1].comments = 12
            }
            let updated = items[change == nil ? 10 : 1].id
            if change == "reorder" {
                items.swapAt(1, 2)
            }
            var reply = page(items, "live", ago: 0)
            if part == .scrollMetadata, let index = reply.items.firstIndex(where: { $0.id == updated }) {
                reply.items[index].updatedAt = Date(timeIntervalSinceNow: -180).formatted(.iso8601)
                reply.revision = "r2"
            }
            return .success(reply)
        }
    }
#endif
