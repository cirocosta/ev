import Foundation

// The list of issues or pull requests, apart from the view so that tests
// drive it event by event: a read fenced by generation, and for a warm
// open pull request list, a paging run fenced by page 1's revision.

public extension GitHub {
    /// What a list shows: the server, repository, kind and state filter.
    struct ListQuery: Hashable, Sendable {
        public var server: URL
        public var repository: Repository
        public var kind: Kind
        public var state: String
        /// Reads open pull requests through the warm endpoint.
        public var warm: Bool
        var keepsFirstPage: Bool {
            state == "open" && !warm
        }

        public init(server: URL, repository: Repository, kind: Kind, state: String, warm: Bool = false) {
            self.server = server
            self.repository = repository
            self.kind = kind
            self.state = state
            self.warm = warm && kind == .pull && state == "open"
        }
    }

    /// One request of a list: only the answer to the request in flight,
    /// for the query and generation on screen, is applied.
    struct ListTicket: Hashable, Sendable {
        public var query: ListQuery
        public var generation: Int
        public var cursor: Int
        /// A warm page 1 checked with GitHub now, the rows on screen kept.
        public var refresh = false
        /// The live run a warm later page continues.
        public var paging: String?
        /// How long to wait before sending it: a retry of a page 1 the
        /// server is still loading is paced.
        public var delay: Duration = .zero
        /// Tells apart two asks for the same page of the same run.
        var serial = 0
        var keepsTail = true
        /// Replaces the rows even when page 1 is unchanged: a write made
        /// them stale.
        var reread = false
    }

    enum ListPhase: Equatable, Sendable {
        case idle, loading, ready, empty
        case failed(ErrorText)
    }

    /// When a warm list's page 1 was last checked with GitHub.
    struct Freshness: Equatable, Sendable {
        public var fetchedAt: Date?
        /// The last check failed, or is at least six minutes old.
        public var stale: Bool
        /// A check runs on the server.
        public var checking: Bool

        public init(fetchedAt: Date?, stale: Bool, checking: Bool) {
            self.fetchedAt = fetchedAt
            self.stale = stale
            self.checking = checking
        }
    }

    /// The row to keep at the top after page 1 changed under it.
    struct ListAnchor: Equatable, Sendable {
        public var id: Int
        var change: Int
    }

    /// Pages of issues or pull requests. A new query or a refresh starts
    /// a generation; a late page of an older one is dropped. A failed next
    /// page keeps the rows and its cursor for a retry.
    ///
    /// A warm list (#1514) shows the server's saved page 1 at once. Only
    /// a revalidated live page 1 starts a paging run: GitHub's offset
    /// pages move, so a live page 2 after a saved page 1 can skip a pull
    /// request that moved to the front. A changed page 1 replaces the
    /// rows and the run together; an unchanged one touches neither.
    struct ListModel: Sendable {
        public private(set) var query: ListQuery?
        public private(set) var generation = 0
        public private(set) var rows: [Item] = []
        public private(set) var next: Int?
        public private(set) var phase = ListPhase.idle
        /// The error of a next page; the rows before it stay.
        public private(set) var pageError: ErrorText?
        public private(set) var inFlight: ListTicket?
        /// Pull requests seen merged, which a later row cannot demote.
        public private(set) var merges = MergeEvidence()
        /// A warm list's page 1 check; nil for any other list.
        public private(set) var freshness: Freshness?
        public private(set) var anchor: ListAnchor?
        /// Counts the times a warm page 1 replaced the rows.
        public private(set) var rebuilds = 0
        private var revision: String?
        private var paging: String?
        /// Whether the rows start with a live page 1: only then may a
        /// warm list page.
        private var live = false
        /// Whether a later page of the live run was shown.
        private var tail = false
        /// `more()` is wanted again: page 1 was loading, stale, or its
        /// run superseded, or a live page 1 answers a wish to page.
        private var again = false
        /// The person reached the last row and no later page answered
        /// that yet. Kept apart from `again`: an unchanged page 1 keeps
        /// its rows, so the last row does not appear again to ask.
        private var demand = false
        /// Loading answers to page 1 in a row.
        private var pending = 0
        private var firstPage: Page?
        private var retryFirst = false
        /// Whether the saved page 1 had a continuation, as the server
        /// hints; nil when it does not say.
        private var hasMore: Bool?
        /// Servers whose warm list is switched off.
        private var unwarmed: Set<URL> = []
        private var serial = 0
        /// After a write: read pages again until this many rows show.
        private var refill: Int?
        /// Page 1 retries while the server is still loading it.
        static let patience = 3

        public init() {}

        /// Shows `query` from its first page.
        @discardableResult
        public mutating func open(_ query: ListQuery) -> ListTicket {
            self.query = unflagged(query)
            return restart(refresh: false)
        }

        /// Shows `query` unless it is on screen already, as when the view
        /// comes back from a pull request. A server whose warm list is
        /// switched off gets the unflagged list.
        @discardableResult
        public mutating func show(_ query: ListQuery) -> ListTicket? {
            guard unflagged(query) != self.query else { return nil }
            return open(query)
        }

        private func unflagged(_ query: ListQuery) -> ListQuery {
            var query = query
            if unwarmed.contains(query.server) {
                query.warm = false
            }
            return query
        }

        /// The first page again: a new generation, or for a warm list
        /// with rows, a check of page 1 that keeps them on screen.
        @discardableResult
        public mutating func refresh(keepingTail: Bool = false) -> ListTicket? {
            guard let query else { return nil }
            guard query.warm || query.keepsFirstPage, !rows.isEmpty else {
                return restart(refresh: query.warm || query.keepsFirstPage)
            }
            return revalidate(keepingTail: keepingTail)
        }

        /// Checks an older server snapshot without dropping the displayed rows.
        @discardableResult
        public mutating func refreshWarmOnOpen(now: Date) -> ListTicket? {
            guard query?.warm == true, inFlight == nil, !wantsMore,
                  let freshness, !freshness.checking, let checked = freshness.fetchedAt,
                  now.timeIntervalSince(checked) > 60
            else { return nil }
            return revalidate()
        }

        private mutating func restart(refresh: Bool) -> ListTicket {
            generation += 1
            refill = nil
            rows = []
            next = nil
            pageError = nil
            phase = .loading
            freshness = nil
            revision = nil
            paging = nil
            live = false
            tail = false
            again = false
            demand = false
            pending = 0
            hasMore = nil
            firstPage = nil
            retryFirst = false
            return ticket(1, refresh: refresh)
        }

        private mutating func revalidate(after delay: Duration = .zero, keepingTail: Bool = true) -> ListTicket {
            pageError = nil
            again = false
            return ticket(1, refresh: true, delay: delay, keepingTail: keepingTail)
        }

        /// A saved prefix gives the eye something to read while page 1 loads.
        /// Only the checked reply can establish the next cursor.
        public mutating func seed(_ page: Page, for ticket: ListTicket) {
            guard ticket == inFlight, ticket.cursor == 1, ticket.query.keepsFirstPage,
                  rows.isEmpty, !page.items.isEmpty, page.matches(ticket.query, cursor: 1)
            else { return }
            append(page.items)
            phase = .ready
        }

        private mutating func ticket(
            _ cursor: Int, refresh: Bool = false, paging: String? = nil, delay: Duration = .zero,
            keepingTail: Bool = true
        ) -> ListTicket {
            serial += 1
            let ticket = ListTicket(
                query: query!, generation: generation, cursor: cursor, refresh: refresh, paging: paging,
                delay: delay, serial: serial, keepsTail: keepingTail
            )
            inFlight = ticket
            return ticket
        }

        /// The next page, unless one is in flight or there is none. A warm
        /// list without a live page 1 checks page 1 first. `atEnd` says
        /// the person reached the last row: a warm list keeps that wish,
        /// even with a check in flight, until a later page answers it.
        @discardableResult
        public mutating func more(atEnd: Bool = false) -> ListTicket? {
            guard let query else { return nil }
            if atEnd, query.warm || query.keepsFirstPage {
                demand = true
            }
            guard inFlight == nil else { return nil }
            if retryFirst {
                return revalidate()
            }
            if query.warm, !live {
                guard !rows.isEmpty || again else { return nil }
                // a page 1 still loading is asked for again, each time later.
                let delay = again && pending > 0 ? Duration.seconds(1 << (pending - 1)) : .zero
                return revalidate(after: delay)
            }
            guard let next else {
                demand = false
                return nil
            }
            demand = false
            pageError = nil
            if refill != nil {
                again = false
            }
            return ticket(next, paging: paging)
        }

        /// The last row came on screen. A live run pages on. A fresh warm
        /// prefix checks page 1 only when the server hints more follow
        /// (`has_more`); without the hint, a row on screen is no reason
        /// to ask GitHub, and Load More asks instead. Only the live page
        /// 1 that the check returns may start a tail. A check that runs
        /// anyway, or is due, keeps the wish to page.
        @discardableResult
        public mutating func reachedEnd() -> ListTicket? {
            guard let query, query.warm, !live, !again, inFlight == nil, hasMore != true else {
                return more(atEnd: true)
            }
            return nil
        }

        /// Whether a Load More row stands at the end, with nothing in
        /// flight: a warm prefix the server does not say is complete
        /// (`has_more` true, or absent from an older server), or a live
        /// run whose next page was not asked for.
        public var offersMore: Bool {
            if query?.keepsFirstPage == true, !rows.isEmpty, inFlight == nil, pageError == nil {
                return next != nil
            }
            guard query?.warm == true, !rows.isEmpty, inFlight == nil, pageError == nil, !again else { return false }
            return live ? next != nil : hasMore != false
        }

        /// Whether a warm page 1 check is in flight.
        public var revalidating: Bool {
            inFlight?.refresh == true
        }

        /// Applies an answer; false when it belongs to a request no longer
        /// in flight. A page with no rows but a next cursor, as the issues
        /// endpoint gives when a page holds only pull requests, leaves
        /// `wantsMore` true. `visible` names the rows on screen, from which
        /// a changed warm page 1 picks the one to keep in place.
        @discardableResult
        public mutating func apply(
            _ ticket: ListTicket, _ result: Result<Page, Error>, visible: Set<Int> = []
        ) -> Bool {
            guard ticket == inFlight, ticket.query == query, ticket.generation == generation else { return false }
            inFlight = nil
            switch result {
            case let .success(page):
                guard page.repository.caseInsensitiveCompare(ticket.query.repository.fullName) == .orderedSame,
                      page.kind == ticket.query.kind
                else {
                    phase = rows.isEmpty ? .failed("The server answered for another list") : phase
                    return false
                }
                if ticket.query.keepsFirstPage, ticket.cursor == 1 {
                    applyOpenFirst(page, keepingTail: ticket.keepsTail, visible: visible)
                } else if !ticket.query.warm {
                    append(page.items)
                    next = page.next
                } else if ticket.cursor == 1 {
                    applyFirst(page, refresh: ticket.refresh, reread: ticket.reread, visible: visible)
                } else if page.revision == revision {
                    append(page.items)
                    next = page.next
                    tail = true
                } else {
                    // a tail of another run than the rows: page 1 again.
                    live = false
                    again = true
                }
                if page.source != "loading" {
                    phase = rows.isEmpty && next == nil ? .empty : .ready
                    continueRefill(ticket)
                }
            case let .failure(error):
                refill = nil
                fail(ticket, error)
            }
            return true
        }

        private mutating func applyOpenFirst(_ page: Page, keepingTail: Bool, visible: Set<Int>) {
            retryFirst = false
            if !keepingTail || firstPage?.items != page.items || firstPage?.next != page.next {
                let old = rows
                if rows != page.items {
                    rows = []
                    append(page.items)
                    rebuilds += 1
                    anchor = keep(old, visible).map { ListAnchor(id: $0, change: rebuilds) }
                }
                next = page.next
            }
            firstPage = page
            again = demand && next != nil
            demand = false
        }

        private mutating func append(_ items: [Item]) {
            var seen = Set(rows.map(\.id))
            for item in items where seen.insert(item.id).inserted {
                merges.observe(item)
                rows.append(merges.shown(item))
            }
        }

        private mutating func applyFirst(_ page: Page, refresh: Bool, reread: Bool, visible: Set<Int>) {
            if page.source == "loading" {
                // the server has no rows yet; ask again, keeping any shown.
                live = false
                pending += 1
                guard pending <= Self.patience else {
                    // a bounded wait: then the person asks again.
                    pending = 0
                    freshness = Freshness(fetchedAt: freshness?.fetchedAt, stale: true, checking: false)
                    if rows.isEmpty {
                        phase = .failed("GitHub has not answered yet")
                    } else {
                        pageError = "GitHub has not answered yet"
                    }
                    return
                }
                freshness = Freshness(fetchedAt: freshness?.fetchedAt, stale: false, checking: true)
                if rows.isEmpty {
                    phase = .loading
                }
                again = true
                return
            }
            pending = 0
            hasMore = page.source == "warm" ? page.hasMore : nil
            let stale = page.stale ?? false
            let checking = page.checking ?? false
            freshness = Freshness(fetchedAt: page.fetchedAt.flatMap(EvTime.parse), stale: stale, checking: checking)
            if page.revision != revision || rows.isEmpty || reread {
                let old = rows
                rows = []
                append(page.items)
                tail = false
                revision = page.revision
                rebuilds += 1
                if !old.isEmpty {
                    // fence every reply of the replaced run.
                    generation += 1
                    anchor = keep(old, visible).map { ListAnchor(id: $0, change: rebuilds) }
                }
            }
            live = page.source == "live"
            paging = live ? page.paging : nil
            if !tail {
                next = live ? page.next : nil
            }
            if live, demand {
                // the person reached the end: go on to the next page once.
                again = next != nil
                demand = again
            } else if refresh, !live {
                // no usable continuation: offer to check again, never a tail.
                pageError = "GitHub could not be checked just now"
            } else {
                // an empty fresh page is the empty state, not a cue to ask.
                again = !refresh && (stale || checking)
            }
        }

        /// After a change to the displayed order, keep the top surviving
        /// row unless the list was at its top, where it shows what came in.
        private func keep(_ old: [Item], _ visible: Set<Int>) -> Int? {
            guard !old.lazy.map(\.id).elementsEqual(rows.lazy.map(\.id)) else { return nil }
            let shown = old.filter { visible.contains($0.id) }
            guard let top = shown.first, top.id != old.first?.id else { return nil }
            let listed = Set(rows.map(\.id))
            return shown.first { listed.contains($0.id) }?.id
        }

        private mutating func fail(_ ticket: ListTicket, _ error: Error) {
            let message = ErrorText(error) ?? ErrorText(summary: error.localizedDescription)
            let status = (error as? EvError)?.status
            // a warm list's 404 is the server's known denial too.
            if ticket.query.warm, status == 503, (error as? EvError)?.reason == "github_warm_pulls_disabled" {
                // switched off on the server: the unflagged list, for good.
                unwarmed.insert(ticket.query.server)
                query?.warm = false
                _ = restart(refresh: false)
            } else if (ticket.query.keepsFirstPage && Retained<Page>.loses(error))
                || status == 403 || (ticket.query.warm && status == 404)
            {
                // a known denial: private rows go.
                rows = []
                next = nil
                firstPage = nil
                retryFirst = false
                freshness = nil
                revision = nil
                live = false
                again = false
                demand = false
                phase = .failed(message)
            } else if ticket.query.warm, ticket.cursor > 1, status == 409 {
                // the run was superseded: page 1 again, rows kept, then on.
                live = false
                again = true
                demand = true
            } else if ticket.query.keepsFirstPage, ticket.cursor == 1, !rows.isEmpty {
                retryFirst = true
                pageError = message
            } else if rows.isEmpty {
                next = ticket.cursor
                phase = .failed(message)
            } else if ticket.query.warm, ticket.cursor == 1 {
                // the rows and their last check stay; the badge stops
                // saying checking, or fresh.
                live = false
                freshness = Freshness(fetchedAt: freshness?.fetchedAt, stale: true, checking: false)
                pageError = message
            } else {
                next = ticket.cursor
                pageError = message
            }
        }

        /// Whether the page shown had no rows but more follow, or a warm
        /// page 1 is wanted again.
        public var wantsMore: Bool {
            (again || (rows.isEmpty && next != nil && phase == .ready)) && inFlight == nil && pageError == nil
        }
    }

    /// Once a pull request is seen merged, it stays merged: a less
    /// informative row saying only "closed" cannot offer Reopen.
    struct MergeEvidence: Sendable, Equatable {
        public private(set) var merged: Set<Int> = []

        public init() {}

        public mutating func observe(_ item: Item) {
            if item.kind == .pull, item.state == "merged" {
                merged.insert(item.id)
            }
        }

        public func shown(_ item: Item) -> Item {
            guard item.kind == .pull, merged.contains(item.id), item.state != "merged" else { return item }
            var item = item
            item.state = "merged"
            item.actions?.reopen = false
            return item
        }
    }
}

public extension GitHub.ListModel {
    /// After a write this device confirmed: page 1 again from GitHub,
    /// and the pages shown after it read again rather than kept. An
    /// unchanged page 1 says nothing of a row further down, and an
    /// appended page never updates a row already shown. The new ticket
    /// supersedes any read in flight.
    @discardableResult
    mutating func invalidate() -> GitHub.ListTicket? {
        guard let query else { return nil }
        let shown = rows.count
        if query.warm || query.keepsFirstPage, !rows.isEmpty {
            var ticket = revalidate(keepingTail: false)
            ticket.reread = true
            inFlight = ticket
            refill = shown
            return ticket
        }
        let ticket = restart(refresh: query.warm || query.keepsFirstPage)
        refill = shown > 0 ? shown : nil
        return ticket
    }

    /// Asks for the next page while a refill is short of the rows it
    /// replaces, and only along a run that may page.
    private mutating func continueRefill(_ ticket: GitHub.ListTicket) {
        guard let target = refill else { return }
        let pages = ticket.query.warm ? live : true
        if rows.count < target, next != nil, pages, pageError == nil {
            again = true
        } else {
            refill = nil
        }
    }
}

extension GitHub.Page {
    func matches(_ query: GitHub.ListQuery, cursor: Int) -> Bool {
        repository.caseInsensitiveCompare(query.repository.fullName) == .orderedSame
            && kind == query.kind && state == query.state && page == cursor
    }
}

public extension EvClient {
    /// Reads `ticket`'s page after its delay. Nil when cancelled first,
    /// as when the person leaves the list: nothing is sent or applied.
    func githubList(for ticket: GitHub.ListTicket) async -> Result<GitHub.Page, Error>? {
        if ticket.delay > .zero {
            try? await Task.sleep(for: ticket.delay)
        }
        guard !Task.isCancelled else { return nil }
        let result: Result<GitHub.Page, Error>
        do {
            if ticket.cursor == 1, ticket.query.keepsFirstPage {
                result = try await .success(githubOpenPages.read(ticket.query, refresh: ticket.refresh, using: self))
            } else {
                result = try await .success(githubList(
                    ticket.query.repository, kind: ticket.query.kind, state: ticket.query.state, page: ticket.cursor,
                    warm: ticket.query.warm, refresh: ticket.refresh, paging: ticket.paging
                ))
            }
        } catch {
            if ticket.cursor > 1, ticket.query.keepsFirstPage, GitHub.Retained<GitHub.Page>.loses(error) {
                await forgetGitHubOpen(ticket.query)
            }
            result = .failure(error)
        }
        return Task.isCancelled ? nil : result
    }
}
