import Foundation

// Two state machines of the GitHub pages, apart from the views so that
// tests drive them event by event: a draft that survives a lost reply,
// and a log selection that a late answer cannot replace. The list is in
// GitHubList.swift.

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
        /// `new-issue`, `new-pull`, `review`, `merge`.
        public var purpose: String
        public var kind: Kind?
        public var number: Int?
        public var commentId: Int?
        /// A comment on a line of the diff: where it goes. Each line keeps
        /// its own draft.
        public var anchor: Anchor?
        public var account: String?

        public init(
            server: URL, repository: Repository, purpose: String, kind: Kind? = nil, number: Int? = nil,
            commentId: Int? = nil, anchor: Anchor? = nil, account: String? = nil
        ) {
            self.server = server.absoluteString
            self.repository = purpose == "review" ? repository.fullName.lowercased() : repository.fullName
            self.purpose = purpose
            self.kind = kind
            self.number = number
            self.commentId = commentId
            self.anchor = anchor
            self.account = account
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

    struct DraftPhoto: Codable, Equatable, Identifiable, Sendable {
        public let id: String
        public let url: URL

        public init(url: URL) {
            id = EvID.make()
            self.url = url
        }

        fileprivate func markdown(alt: String) -> String {
            "![\(alt)](<\(url.absoluteString)>)"
        }

        /// The photos as the body ends with them. Several are told apart
        /// by number, for a screen reader and anyone without the image;
        /// `numbered: false` is how clients before that wrote them.
        fileprivate static func markdown(_ photos: [DraftPhoto], numbered: Bool = true) -> [String] {
            photos.enumerated().map { i, photo in
                photo.markdown(alt: numbered && photos.count > 1 ? "Photo \(i + 1)" : "Photo")
            }
        }
    }

    /// A draft that outlives the sheet, the connection and the app: its
    /// text, its revision, and the write in flight with its id.
    struct Draft: Codable, Sendable, Equatable {
        public var target: DraftTarget
        public var title: String
        public var body: String
        // Older clients can still display and send the full Markdown body.
        private var attachedPhotos: [DraftPhoto]?
        public var pullHead: String?
        public var pullBase: String?
        public var pullIsDraft: Bool?
        public var pullLabels: [String]?
        public var reviewHead: String?
        public var reviewEvent: String?
        /// A verified pull request whose requested labels did not all land.
        public var createdPull: Receipt?
        public var pullLabelNotice: String?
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
                attachedPhotos = nil
                revision += 1
            }
        }

        /// The editor can hide only the suffix that these rows still own.
        public var photoContent: (text: String, photos: [DraftPhoto]) {
            guard let attachedPhotos, !attachedPhotos.isEmpty else { return (body, []) }
            for numbered in [true, false] {
                let markdown = DraftPhoto.markdown(attachedPhotos, numbered: numbered).joined(separator: "\n\n")
                if body.utf8.elementsEqual(markdown.utf8) {
                    return ("", attachedPhotos)
                }
                let suffix = "\n\n" + markdown
                let bytes = body.utf8
                let count = suffix.utf8.count
                if bytes.suffix(count).elementsEqual(suffix.utf8),
                   let text = String(bytes: bytes.dropLast(count), encoding: .utf8)
                {
                    return (text, attachedPhotos)
                }
            }
            return (body, [])
        }

        public mutating func editText(_ text: String) {
            replacePhotoContent(text, photoContent.photos)
        }

        public mutating func attachPhoto(_ url: URL) {
            attachPhoto(DraftPhoto(url: url))
        }

        public mutating func attachPhoto(_ photo: DraftPhoto) {
            let (text, photos) = photoContent
            replacePhotoContent(text, photos + [photo])
        }

        public mutating func removePhoto(id: String) {
            let (text, photos) = photoContent
            replacePhotoContent(text, photos.filter { $0.id != id })
        }

        private mutating func replacePhotoContent(_ text: String, _ photos: [DraftPhoto]) {
            let parts = DraftPhoto.markdown(photos)
            edit(body: ((text.isEmpty ? [] : [text]) + parts).joined(separator: "\n\n"))
            attachedPhotos = photos.isEmpty ? nil : photos
        }

        public mutating func editPull(
            head: String? = nil, base: String? = nil, isDraft: Bool? = nil, labels: Set<String>? = nil
        ) {
            if let head, head != pullHead {
                pullHead = head
                revision += 1
            }
            if let base, base != pullBase {
                pullBase = base
                revision += 1
            }
            if let isDraft, isDraft != pullIsDraft {
                pullIsDraft = isDraft
                revision += 1
            }
            if let labels {
                let names = labels.isEmpty ? nil : labels.sorted()
                if names != pullLabels {
                    pullLabels = names
                    revision += 1
                }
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
            let labelSteps = status.receipt?.labelSteps ?? []
            if labelSteps.contains(where: { $0.phase == "queued" || $0.phase == "claimed" }) {
                return false
            }
            if submission.operation.kind == "pull.labels.add", createdPull != nil,
               ["applied", "unknown", "rejected"].contains(status.phase)
            {
                self.submission = nil
                pullLabelNotice = status.phase == "applied"
                    ? nil : status.error?.message ?? "Check the pull request before trying again."
                return status.phase == "applied"
            }
            switch status.phase {
            case "applied":
                if submission.operation.kind == "review.create", !verifiesReview(
                    status.receipt,
                    for: submission.operation
                ) {
                    self.submission?.outcome = .unknown("The owner did not return a verified review receipt.")
                    return false
                }
                if submission.operation.kind == "pull.create", submission.operation.labels?.isEmpty == false {
                    guard let receipt = status.receipt, let number = receipt.number, number > 0 else { return false }
                    if labelSteps.isEmpty || labelSteps.contains(where: { $0.phase != "applied" }) {
                        createdPull = receipt
                        pullLabelNotice = labelSteps.compactMap(\.error).first?.message
                            ?? "Check which labels were added on GitHub."
                        self.submission = nil
                        return false
                    }
                    self.submission = nil
                    return true
                }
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

        private func verifiesReview(_ receipt: Receipt?, for operation: Operation) -> Bool {
            let states = ["COMMENT": "COMMENTED", "APPROVE": "APPROVED", "REQUEST_CHANGES": "CHANGES_REQUESTED"]
            guard let receipt, let id = receipt.id, id > 0,
                  receipt.number == target.number, receipt.repository?.lowercased() == target.repository,
                  let user = receipt.userId, user > 0,
                  let commit = operation.commitId, receipt.commitId == commit,
                  let expected = states[operation.event ?? ""], receipt.state == expected
            else { return false }
            return true
        }

        /// A failure to hear from the server about the write `id`: one that
        /// may have arrived stays pending, to be observed under its id; one
        /// the server refused when it was sent is rejected. A failure about
        /// an earlier write changes nothing.
        public mutating func failed(_ error: Error, operation id: String) {
            guard let submission, submission.operation.id == id else { return }
            if submission.operation.kind == "review.create" {
                self.submission?.outcome = .unknown("Could not verify the outcome. Check status on the original owner.")
                return
            }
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
        public var before: Int?
        /// Only a selection and its retries also fetch job annotations.
        public fileprivate(set) var loadsAnnotations = false
        fileprivate var position: Int?
        fileprivate var expected: Range<Int>?
    }

    enum LogState: Equatable, Sendable {
        case idle, loading
        case readable(Segment)
        case notYet, inaccessible, unavailable, tooLarge
        case failed(ErrorText)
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
        private var lastRequest: LogTicket?

        private struct Visit: Sendable {
            let offset: Int?
            let before: Int?
            let edges: Range<Int>
        }

        // a bounded, contiguous chain of nonempty windows. Looking up a
        // neighbor never scans the log or history.
        private static let maxVisitedWindows = 1024
        private var visited: [Int: Visit] = [:]
        private var position = 0
        private var visitedAttempt: Int?

        public init() {}

        /// `key.attempt` 0 is an attempt not known yet: the answer says it.
        public mutating func select(_ key: JobKey) -> LogTicket {
            selected = key
            state = .loading
            visited.removeAll()
            visitedAttempt = nil
            if job?.id != key.jobId {
                job = nil
            }
            return request(LogTicket(key: key, generation: generation, loadsAnnotations: true))
        }

        /// Another segment of the selected log.
        public mutating func page(_ offset: Int, earlier: Bool = false) -> LogTicket? {
            guard let selected else { return nil }
            var ticket = LogTicket(
                key: selected, generation: generation, offset: earlier ? nil : offset, before: earlier ? offset : nil
            )
            if case .readable = state, let current = visited[position],
               offset == (earlier ? current.edges.lowerBound : current.edges.upperBound)
            {
                let neighbor = position + (earlier ? -1 : 1)
                ticket.position = neighbor
                if let visit = visited[neighbor] {
                    // direction-dependent line snapping (including the default
                    // error-centered slice) can produce a different window.
                    ticket.offset = visit.offset
                    ticket.before = visit.before
                    ticket.expected = visit.edges
                }
            }
            return request(ticket)
        }

        /// Reissue the same recipe and edge check only while its job is selected.
        public mutating func retry(for key: JobKey) -> LogTicket? {
            guard case .failed = state, selected == key, let lastRequest else { return nil }
            state = .loading
            return request(lastRequest)
        }

        private mutating func request(_ recipe: LogTicket) -> LogTicket {
            generation += 1
            var ticket = recipe
            ticket.generation = generation
            lastRequest = ticket
            return ticket
        }

        private mutating func record(_ segment: Segment, for ticket: LogTicket, attempt: Int) {
            // a nonadjacent request starts a new chain; it must not mix
            // overlapping windows into the history of the old chain.
            if ticket.position == nil || segment.offset == segment.end {
                visited.removeAll()
            }
            guard segment.offset < segment.end else { return }
            let prior = position
            position = ticket.position ?? 0
            visitedAttempt = attempt
            visited[position] = Visit(
                offset: ticket.offset,
                before: ticket.before,
                edges: segment.offset ..< segment.end
            )
            if visited.count > Self.maxVisitedWindows {
                // only extending one end can grow the chain; drop the other.
                let distance = position > prior ? -Self.maxVisitedWindows : Self.maxVisitedWindows
                visited.removeValue(forKey: position + distance)
            }
        }

        @discardableResult
        public mutating func apply(_ ticket: LogTicket, _ result: Result<Log, Error>) -> Bool {
            guard ticket.key == selected, ticket.generation == generation else { return false }
            accepted += 1
            switch result {
            case let .success(log):
                let attempt = visitedAttempt ?? ticket.key.attempt
                guard log.job.id == ticket.key.jobId, attempt == 0 || log.job.attempt == attempt else {
                    // the answer to the request on screen, about another job:
                    // said, not shown, and not waited for forever.
                    job = nil
                    state = .failed("GitHub answered about another job or attempt")
                    return true
                }
                job = log.job
                switch log.state {
                case "readable":
                    if let expected = ticket.expected,
                       log.segment?.offset != expected.lowerBound || log.segment?.end != expected.upperBound
                    {
                        state = .failed("GitHub did not return the requested visited log window")
                    } else if let before = ticket.before,
                              !(log.segment.map { $0.end == before && $0.offset < before } ?? false)
                    {
                        state = .failed("GitHub did not return the requested earlier log window")
                    } else if let offset = ticket.offset, log.segment?.offset != offset {
                        state = .failed("GitHub did not return the requested later log window")
                    } else if let segment = log.segment {
                        if segment.offset < 0 || segment.offset > segment.end || segment.end > segment.total {
                            state = .failed("GitHub returned invalid log bounds")
                        } else {
                            state = .readable(segment)
                            record(segment, for: ticket, attempt: log.job.attempt)
                        }
                    } else {
                        state = .unavailable
                    }
                case "not_yet": state = .notYet
                case "inaccessible": state = .inaccessible
                case "unavailable": state = .unavailable
                case "too_large": state = .tooLarge
                default: state = .failed("GitHub did not serve the log; try again")
                }
            case let .failure(error):
                state = .failed(ErrorText(error) ?? ErrorText(summary: error.localizedDescription))
            }
            return true
        }
    }
}
