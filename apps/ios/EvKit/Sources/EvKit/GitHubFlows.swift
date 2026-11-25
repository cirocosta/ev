import Foundation

// The three state machines of the GitHub pages, apart from the views so
// that tests drive them event by event: a list read fenced by generation,
// a draft that survives a lost reply, and a log selection that a late
// answer cannot replace. See specs/github in the repository for the
// models these follow.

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

// MARK: drafts

public extension GitHub {
    /// What a draft writes to: a new comment on an item, an edit of an
    /// item or comment, a reply to a review thread, or a new issue.
    /// A line of a pull request's diff, as a new review comment names it.
    struct Anchor: Hashable, Codable, Sendable {
        public var path: String
        /// `RIGHT` for an added or unchanged line, `LEFT` for a removed one.
        public var side: String
        public var line: Int
        /// The full head commit the diff was read at.
        public var commit: String
        /// The base it was read against: at the same head, another base can
        /// put other removed text at the same left-side line.
        public var base: String?

        public init(path: String, side: String, line: Int, commit: String, base: String? = nil) {
            self.path = path
            self.side = side
            self.line = line
            self.commit = commit
            self.base = base
        }
    }

    struct DraftTarget: Hashable, Codable, Sendable {
        public var server: String
        public var repository: String
        /// `comment`, `reply`, `line-comment`, `edit-item`, `edit-comment`,
        /// `new-issue`, `new-pull`.
        public var purpose: String
        public var kind: Kind?
        public var number: Int?
        public var commentId: Int?
        /// A comment on a line of the diff: where it goes. Each line keeps
        /// its own draft.
        public var anchor: Anchor?

        public init(
            server: URL, repository: Repository, purpose: String, kind: Kind? = nil, number: Int? = nil,
            commentId: Int? = nil, anchor: Anchor? = nil
        ) {
            self.server = server.absoluteString
            self.repository = repository.fullName
            self.purpose = purpose
            self.kind = kind
            self.number = number
            self.commentId = commentId
            self.anchor = anchor
        }
    }

    enum Outcome: Codable, Sendable, Equatable {
        /// Sent, or about to be; no answer yet.
        case pending
        /// The reply was lost: it may have been applied. Not sent again.
        case unknown(String)
        case rejected(String)
        /// The remote copy changed since the edit began.
        case conflict(Expect)
    }

    /// A write sent for one revision of a draft, under the id chosen for it.
    struct Submission: Codable, Sendable, Equatable {
        public var operation: Operation
        public var revision: Int
        public var outcome: Outcome
        /// A refusal of a repeated POST cannot settle the first POST.
        /// Drafts saved by older clients have no flag until their first retry.
        fileprivate var retried: Bool?
    }

    /// A draft that outlives the sheet, the connection and the app: its
    /// text, its revision, and the write in flight with its id.
    struct Draft: Codable, Sendable, Equatable {
        public var target: DraftTarget
        public var title: String
        public var body: String
        public var revision = 0
        /// For an edit: the values it began from.
        public var base: Expect?
        public var submission: Submission?

        public init(target: DraftTarget, title: String = "", body: String = "", base: Expect? = nil) {
            self.target = target
            self.title = title
            self.body = body
            self.base = base
        }

        public mutating func edit(title: String? = nil, body: String? = nil) {
            if let title, title != self.title {
                self.title = title
                revision += 1
            }
            if let body, body != self.body {
                self.body = body
                revision += 1
            }
        }

        /// The write to send now. While one is pending or unknown it is
        /// that one again, with its id, so a double tap or a reconnect only
        /// observes it. Otherwise a new one, for this revision.
        public mutating func send(_ make: (String) -> Operation) -> Operation {
            if let submission, submission.outcome == .pending || isUnknown {
                if submission.outcome == .pending {
                    self.submission?.retried = true
                }
                return submission.operation
            }
            let operation = make(EvID.make())
            submission = Submission(operation: operation, revision: revision, outcome: .pending)
            return operation
        }

        public var isUnknown: Bool {
            if case .unknown = submission?.outcome {
                return true
            }
            return false
        }

        /// Gives up on an unknown write: the next send is a new one, which
        /// may write a second time. The person chooses it.
        public mutating func abandon() {
            submission = nil
        }

        /// Applies what the server said of a write. Returns true when the
        /// draft is done: the write was applied and nothing was typed
        /// since it was sent. A later revision stays as the draft.
        @discardableResult
        public mutating func settle(_ status: OperationStatus) -> Bool {
            guard let submission, submission.operation.id == status.id else { return false }
            switch status.phase {
            case "applied":
                self.submission = nil
                return revision == submission.revision
            case "rejected":
                let message = status.error?.message ?? "GitHub refused it"
                if status.error?.code == "conflict", let current = status.current {
                    self.submission?.outcome = .conflict(current)
                } else {
                    self.submission?.outcome = .rejected(message)
                }
            case "unknown":
                self.submission?.outcome = .unknown(status.error?.message ?? "The outcome is unknown")
            default:
                self.submission?.outcome = .pending
            }
            return false
        }

        /// A failure to hear from the server about the write `id`: one that
        /// may have arrived stays pending, to be observed under its id; one
        /// the server refused when it was sent is rejected. A failure about
        /// an earlier write changes nothing.
        public mutating func failed(_ error: Error, operation id: String) {
            guard let submission, submission.operation.id == id else { return }
            // only the answer to the send itself can refuse it. Once the
            // outcome is unknown, a 403 or 404 is about the lookup, and the
            // write keeps its id and its warning.
            if case .pending = submission.outcome, let e = error as? EvError, e.isRefusal {
                self.submission?.outcome = submission.retried == true ? .unknown(e.message) : .rejected(e.message)
            }
        }
    }

    /// Drafts kept in a file, so a relaunch finds the write in flight.
    struct DraftShelf: Sendable {
        public let url: URL

        public init(url: URL) {
            self.url = url
        }

        public static var standard: DraftShelf {
            let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
                ?? FileManager.default.temporaryDirectory
            return DraftShelf(url: base.appendingPathComponent("github-drafts.json"))
        }

        public func load() -> [Draft] {
            guard let data = try? Data(contentsOf: url) else { return [] }
            return (try? JSONDecoder().decode([Draft].self, from: data)) ?? []
        }

        public func save(_ drafts: [Draft]) throws {
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(), withIntermediateDirectories: true
            )
            try JSONEncoder().encode(drafts).write(to: url, options: .atomic)
        }
    }
}

// MARK: logs

public extension GitHub {
    /// One job of one attempt of a run, for one head, on one server.
    struct JobKey: Hashable, Sendable {
        public var server: URL
        public var repository: Repository
        public var headSha: String
        public var runId: Int
        public var attempt: Int
        public var jobId: Int

        public init(server: URL, repository: Repository, headSha: String, runId: Int, attempt: Int, jobId: Int) {
            self.server = server
            self.repository = repository
            self.headSha = headSha
            self.runId = runId
            self.attempt = attempt
            self.jobId = jobId
        }
    }

    struct LogTicket: Hashable, Sendable {
        public var key: JobKey
        public var generation: Int
        public var offset: Int?
    }

    enum LogState: Equatable, Sendable {
        case idle, loading
        case readable(Segment)
        case notYet, inaccessible, unavailable, tooLarge
        case failed(String)
    }

    /// The log on screen. Selecting another job or attempt, a new head, or
    /// another server starts a generation; an answer of an earlier one,
    /// or for another job than it asked about, is dropped.
    struct LogModel: Sendable {
        public private(set) var selected: JobKey?
        public private(set) var generation = 0
        public private(set) var state = LogState.idle
        /// The job as its log's answer described it: conclusion and steps
        /// stay visible whatever the log's state.
        public private(set) var job: Job?
        /// Counts the answers taken: one more for each, none for a request.
        /// What the page made of an answer is good while this is unchanged.
        public private(set) var accepted = 0

        public init() {}

        /// `key.attempt` 0 is an attempt not known yet: the answer says it.
        public mutating func select(_ key: JobKey) -> LogTicket {
            selected = key
            generation += 1
            state = .loading
            if job?.id != key.jobId {
                job = nil
            }
            return LogTicket(key: key, generation: generation, offset: nil)
        }

        /// Another segment of the selected log.
        public mutating func page(_ offset: Int) -> LogTicket? {
            guard let selected else { return nil }
            generation += 1
            return LogTicket(key: selected, generation: generation, offset: offset)
        }

        @discardableResult
        public mutating func apply(_ ticket: LogTicket, _ result: Result<Log, Error>) -> Bool {
            guard ticket.key == selected, ticket.generation == generation else { return false }
            accepted += 1
            switch result {
            case let .success(log):
                guard log.job.id == ticket.key.jobId, ticket.key.attempt == 0 || log.job.attempt == ticket.key.attempt
                else {
                    // the answer to the request on screen, about another job:
                    // said, not shown, and not waited for forever.
                    job = nil
                    state = .failed("GitHub answered about another job or attempt")
                    return true
                }
                job = log.job
                switch log.state {
                case "readable": state = log.segment.map(LogState.readable) ?? .unavailable
                case "not_yet": state = .notYet
                case "inaccessible": state = .inaccessible
                case "unavailable": state = .unavailable
                case "too_large": state = .tooLarge
                default: state = .failed("GitHub did not serve the log; try again")
                }
            case let .failure(error):
                state = .failed(error.localizedDescription)
            }
            return true
        }
    }
}
