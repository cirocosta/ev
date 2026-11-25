import Foundation

// The list of issues or pull requests, apart from the view so that tests
// drive it event by event: a read fenced by generation. See
// specs/github/ListPages.tla for the model it follows.

public extension GitHub {
    /// What a list shows: the server, repository, kind and state filter.
    struct ListQuery: Hashable, Sendable {
        public var server: URL
        public var repository: Repository
        public var kind: Kind
        public var state: String

        public init(server: URL, repository: Repository, kind: Kind, state: String) {
            self.server = server
            self.repository = repository
            self.kind = kind
            self.state = state
        }
    }

    /// One request of a list: only the answer to the request in flight,
    /// for the query and generation on screen, is applied.
    struct ListTicket: Hashable, Sendable {
        public var query: ListQuery
        public var generation: Int
        public var cursor: Int
    }

    enum ListPhase: Equatable, Sendable {
        case idle, loading, ready, empty
        case failed(String)
    }

    /// Pages of issues or pull requests. A new query or a refresh starts
    /// a generation; a late page of an older one is dropped. A failed next
    /// page keeps the rows and its cursor for a retry.
    struct ListModel: Sendable {
        public private(set) var query: ListQuery?
        public private(set) var generation = 0
        public private(set) var rows: [Item] = []
        public private(set) var next: Int?
        public private(set) var phase = ListPhase.idle
        /// The error of a next page; the rows before it stay.
        public private(set) var pageError: String?
        public private(set) var inFlight: ListTicket?
        /// Pull requests seen merged, which a later row cannot demote.
        public private(set) var merges = MergeEvidence()

        public init() {}

        /// Shows `query` from its first page.
        public mutating func open(_ query: ListQuery) -> ListTicket {
            self.query = query
            return restart()
        }

        /// The first page again, as a new generation.
        public mutating func refresh() -> ListTicket? {
            query == nil ? nil : restart()
        }

        private mutating func restart() -> ListTicket {
            generation += 1
            rows = []
            next = nil
            pageError = nil
            phase = .loading
            let ticket = ListTicket(query: query!, generation: generation, cursor: 1)
            inFlight = ticket
            return ticket
        }

        /// The next page, unless one is in flight or there is none.
        public mutating func more() -> ListTicket? {
            guard let query, inFlight == nil, let next else { return nil }
            pageError = nil
            let ticket = ListTicket(query: query, generation: generation, cursor: next)
            inFlight = ticket
            return ticket
        }

        /// Applies an answer; false when it belongs to a request no longer
        /// in flight. A page with no rows but a next cursor, as the issues
        /// endpoint gives when a page holds only pull requests, leaves
        /// `wantsMore` true.
        @discardableResult
        public mutating func apply(_ ticket: ListTicket, _ result: Result<Page, Error>) -> Bool {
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
                var seen = Set(rows.map(\.id))
                for item in page.items where seen.insert(item.id).inserted {
                    merges.observe(item)
                    rows.append(merges.shown(item))
                }
                next = page.next
                phase = rows.isEmpty && next == nil ? .empty : .ready
            case let .failure(error):
                let message = error.localizedDescription
                if (error as? EvError)?.status == 403 {
                    // a known denial: private rows go.
                    rows = []
                    next = nil
                    phase = .failed(message)
                } else if rows.isEmpty {
                    next = ticket.cursor
                    phase = .failed(message)
                } else {
                    next = ticket.cursor
                    pageError = message
                }
            }
            return true
        }

        /// Whether the page shown had no rows but more follow.
        public var wantsMore: Bool {
            rows.isEmpty && next != nil && inFlight == nil && pageError == nil && phase == .ready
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
