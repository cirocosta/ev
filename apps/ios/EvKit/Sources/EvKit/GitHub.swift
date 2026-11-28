import Foundation

private extension KeyedDecodingContainer {
    func decode(
        _ type: GitHub.OptionalResolutionTarget.Type, forKey key: Key
    ) throws -> GitHub.OptionalResolutionTarget {
        try decodeIfPresent(type, forKey: key) ?? .init()
    }
}

/// GitHub as the server presents it: repositories it is configured for,
/// their issues and pull requests, checks and job logs, and writes that
/// survive a lost reply. The server holds the credential; the app never
/// sees it. See docs/github.md.
public enum GitHub {
    public struct Repository: Hashable, Codable, Sendable, Identifiable {
        public var owner: String
        public var name: String
        public var fullName: String
        public var id: String {
            fullName
        }

        public init(owner: String, name: String) {
            self.owner = owner
            self.name = name
            fullName = "\(owner)/\(name)"
        }
    }

    public struct Connection: Decodable, Sendable {
        public var webUrl: String
        public var login: String
        public var repositories: [Repository]
    }

    public enum RepositoryView: String, Sendable {
        case viewer, counts
    }

    public struct ImageUpload: Decodable, Sendable {
        public let url: URL
    }

    public struct RepositoryInfo: Decodable, Sendable {
        public var viewer: Viewer?
        public var openIssues: Int?
        public var openPulls: Int?
    }

    public struct User: Hashable, Codable, Sendable {
        public var login: String?
    }

    public enum Kind: String, Codable, Sendable, Hashable {
        case issue, pull
    }

    /// A row of a list, and the head of a detail.
    public struct Item: Identifiable, Hashable, Codable, Sendable {
        public var id: Int
        public var number: Int
        public var kind: Kind
        public var title: String
        /// `open` or `closed`; for a pull request also `draft` or `merged`.
        public var state: String
        public var author: User?
        public var comments: Int?
        public var updatedAt: String?
        public var htmlUrl: String?
        public var labels: [String]?
        public var body: String?
        public var previewRevision: String?
        public var locked: Bool?
        public var actions: Actions?
        public var head: Branch?
        public var base: Branch?

        public init(id: Int, number: Int, kind: Kind, title: String, state: String) {
            self.id = id
            self.number = number
            self.kind = kind
            self.title = title
            self.state = state
        }
    }

    /// What the server's account may do with an item now.
    public struct Actions: Hashable, Codable, Sendable {
        public var comment: Bool
        public var edit: Bool
        public var close: Bool
        public var reopen: Bool
    }

    public struct Branch: Hashable, Codable, Sendable {
        public var ref: String?
        public var sha: String?
        public var label: String?
        public var repository: String?
    }

    public struct Viewer: Hashable, Codable, Sendable {
        public var login: String
        public var permission: String
        public var defaultBranch: String?

        public var canEditLabels: Bool {
            ["triage", "write", "maintain", "admin"].contains(permission)
        }
    }

    public struct Comment: Identifiable, Hashable, Codable, Sendable {
        public var id: Int
        public var author: User?
        public var body: String
        public var previewRevision: String?
        public var createdAt: String?
        public var htmlUrl: String?
        public var editable: Bool?
    }

    public struct Review: Identifiable, Hashable, Codable, Sendable {
        public var id: Int
        public var author: User?
        public var state: String?
        public var body: String?
        public var previewRevision: String?
        public var submittedAt: String?
        public var commitId: String?

        /// Older owners return the formal review's write receipt in its raw body.
        public var visibleBody: String? {
            guard let body, body.hasPrefix("<!-- ev-operation:") else { return body }
            let separator = body.range(of: "\r\n\r\n").flatMap {
                body[..<$0.lowerBound].contains(where: \.isNewline) ? nil : $0
            } ?? body.range(of: "\n\n")
            let header = body[..<(separator?.lowerBound ?? body.endIndex)]
            guard header.hasSuffix(" -->") else { return body }
            let id = header.dropFirst("<!-- ev-operation:".count).dropLast(" -->".count).utf8
            guard id.count == 32, id.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else { return body }
            return separator.map { String(body[$0.upperBound...]) } ?? ""
        }
    }

    /// An inline review thread: a first comment and its replies, anchored
    /// to a file and line of the commit it was written on.
    public struct Thread: Identifiable, Hashable, Codable, Sendable {
        public var id: Int
        public var path: String?
        public var side: String?
        public var line: Int?
        public var originalLine: Int?
        public var outdated: Bool
        /// Nil when the server could not learn it.
        public var resolved: Bool?
        @OptionalResolutionTarget public var resolutionTarget: ResolutionTarget?
        public var comments: [Comment]
    }

    public struct ResolutionTarget: Hashable, Codable, Sendable {
        public let threadId: String
        public let viewerCanResolve: Bool
        public let viewerCanUnresolve: Bool

        fileprivate var validID: Bool {
            let scalars = threadId.unicodeScalars
            return threadId.utf8.count <= 1024
                && scalars.contains { !$0.properties.isWhitespace }
                && !scalars.contains { $0.properties.generalCategory == .control }
        }

        public func desiredState(from resolved: Bool?, root: Int) -> Bool? {
            guard root > 0, validID, let resolved else { return nil }
            return (resolved ? viewerCanUnresolve : viewerCanResolve) ? !resolved : nil
        }
    }

    @propertyWrapper
    public struct OptionalResolutionTarget: Hashable, Codable, Sendable {
        public var wrappedValue: ResolutionTarget?

        public init(wrappedValue: ResolutionTarget? = nil) {
            self.wrappedValue = wrappedValue
        }

        public init(from decoder: Decoder) throws {
            let target = try? ResolutionTarget(from: decoder)
            wrappedValue = target?.validID == true ? target : nil
        }

        public func encode(to encoder: Encoder) throws {
            try wrappedValue.encode(to: encoder)
        }
    }

    /// The viewer and pull request a mark-ready write pins.
    public struct ReadyEligibility: Decodable, Sendable, Equatable {
        public var pullNodeId: String
        public var viewerNodeId: String

        public init(pullNodeId: String, viewerNodeId: String) {
            self.pullNodeId = pullNodeId
            self.viewerNodeId = viewerNodeId
        }
    }

    /// `GET .../pulls/{n}/ready`: nil `ready` when the account may not
    /// mark the pull request ready now.
    public struct ReadyCheck: Decodable, Sendable {
        public var number: Int
        public var ready: ReadyEligibility?
    }

    public struct Detail: Decodable, Sendable {
        public var repository: String
        public var viewer: Viewer
        public var previewGeneration: String?
        public var item: Item
        public var comments: [Comment]
        public var reviews: [Review]?
        public var threads: [Thread]?
        public var complete: Bool
        /// The head and base the server read before and after the
        /// discussion, unchanged; nil from a server that did not check.
        public var headSha: String?
        public var baseSha: String?
    }

    public struct Checks: Decodable, Sendable {
        public var headSha: String
        public var evaluatedSha: String
        public var source: String
        public var coverage: [String: String]
        public var missing: [Missing]
        /// `failed`, `pending`, `passed`, `empty`, `unknown`, or `partial`.
        public var summary: String
        public var checkRuns: [CheckRun]
        public var statuses: [Status]
    }

    public struct Missing: Hashable, Decodable, Sendable {
        public var source: String
        public var error: String
    }

    public struct CheckRun: Identifiable, Hashable, Decodable, Sendable {
        public var id: Int
        public var name: String
        public var provider: String
        public var status: String
        public var conclusion: String?
        public var outcome: String
        public var detailsUrl: String?
        public var actions: ActionsRun?
    }

    /// The workflow run, attempt and job behind an Actions check run.
    public struct ActionsRun: Hashable, Decodable, Sendable {
        public var runId: Int
        public var jobId: Int
        public var attempt: Int?
        public var attempts: [Attempt]
    }

    public struct Attempt: Hashable, Decodable, Sendable {
        public var attempt: Int
        public var jobId: Int
        public var status: String?
        public var conclusion: String?
    }

    public struct Status: Identifiable, Hashable, Decodable, Sendable {
        public var id: Int
        public var name: String
        public var state: String
        public var outcome: String
        public var description: String?
        public var detailsUrl: String?
    }

    public struct Job: Hashable, Decodable, Sendable {
        public var id: Int
        public var runId: Int
        public var attempt: Int
        public var name: String
        public var status: String
        public var conclusion: String?
        public var outcome: String
        public var htmlUrl: String?
        public var steps: [Step]
        public var failingStep: Int?

        public init(id: Int, runId: Int, attempt: Int, name: String, status: String, conclusion: String?) {
            self.id = id
            self.runId = runId
            self.attempt = attempt
            self.name = name
            self.status = status
            self.conclusion = conclusion
            outcome = conclusion == "success" ? "passed" : "failed"
            steps = []
        }
    }

    public struct Step: Hashable, Decodable, Sendable {
        public var number: Int
        public var name: String
        public var status: String
        public var conclusion: String?
    }

    public struct Annotation: Hashable, Decodable, Sendable {
        public var path: String?
        public var startLine: Int?
        public var level: String?
        public var title: String?
        public var message: String?
    }

    public struct JobDetail: Decodable, Sendable {
        public var job: Job
        public var annotations: [Annotation]
    }

    /// A segment of a job's log, or why there is none: `readable`,
    /// `not_yet`, `inaccessible`, `unavailable`, `too_large` or `error`.
    public struct Log: Decodable, Sendable {
        public var job: Job
        public var state: String
        public var segment: Segment?

        public init(job: Job, state: String, segment: Segment?) {
            self.job = job
            self.state = state
            self.segment = segment
        }
    }

    public struct Segment: Hashable, Decodable, Sendable {
        public var offset: Int
        public var end: Int
        public var total: Int
        public var errorOffset: Int?
        public var text: String

        public init(offset: Int, end: Int, total: Int, errorOffset: Int?, text: String) {
            self.offset = offset
            self.end = end
            self.total = total
            self.errorOffset = errorOffset
            self.text = text
        }
    }

    /// A write, with the id the app chose for it before sending.
    public struct Operation: Hashable, Codable, Sendable {
        public var id: String
        /// `issue.create`, `issue.update`, `pull.create`, `pull.update`,
        /// `comment.create`, `comment.update`, `review_comment.reply` or
        /// `review_comment.create`, `issue.labels.update` or `pull.labels.add`.
        public var kind: String
        public var number: Int?
        public var commentId: Int?
        public var title: String?
        public var body: String?
        public var state: String?
        public var head: String?
        public var base: String?
        public var draft: Bool?
        public var labels: [String]?
        public var add: [String]?
        public var remove: [String]?
        public var expect: Expect?
        /// A new review comment's line: its file, side (`LEFT` or
        /// `RIGHT`), line, and the head commit of the diff it was read on.
        public var path: String?
        public var side: String?
        public var line: Int?
        public var commitId: String?
        public var event: String?
        public var reviewLogin: String?

        public var threadId: String?
        public var resolved: Bool?

        public var pullNodeId: String?
        public var viewerNodeId: String?

        public static func markReady(number: Int, eligibility: ReadyEligibility) -> Self {
            var operation = Self(kind: "pull.mark_ready")
            operation.number = number
            operation.pullNodeId = eligibility.pullNodeId
            operation.viewerNodeId = eligibility.viewerNodeId
            return operation
        }

        public static func setResolution(number: Int, root: Int, target: ResolutionTarget, resolved: Bool) -> Self {
            var result = Self(kind: "review_thread.set_resolution")
            result.number = number
            result.commentId = root
            result.threadId = target.threadId
            result.resolved = resolved
            return result
        }

        public var requiresLabelSelection: Bool {
            labels?.isEmpty == false || kind == "issue.labels.update" || kind == "pull.labels.add"
        }

        public init(id: String = EvID.make(), kind: String) {
            self.id = id
            self.kind = kind
        }
    }

    public struct Expect: Hashable, Codable, Sendable {
        public var title: String?
        public var body: String?
        public var headSha: String?

        public init(title: String? = nil, body: String? = nil) {
            self.title = title
            self.body = body
        }
    }

    /// What the server knows of a write: `queued`, `claimed`, `applied`,
    /// `rejected` or `unknown`.
    public struct OperationStatus: Decodable, Sendable, Equatable {
        public var id: String
        public var phase: String
        public var receipt: Receipt?
        public var error: Failure?
        public var current: Expect?
        public var reconciled: Bool?
        /// A settled mark-ready receipt read again later: the pull request
        /// may have changed since.
        public var historical: Bool?
        /// What a mark-ready status check saw of the pull request now.
        public var readyObservation: String?

        public init(id: String, phase: String, receipt: Receipt? = nil, error: Failure? = nil, current: Expect? = nil) {
            self.id = id
            self.phase = phase
            self.receipt = receipt
            self.error = error
            self.current = current
        }
    }

    public struct Receipt: Hashable, Codable, Sendable {
        public var id: Int?
        public var number: Int?
        public var htmlUrl: String?
        public var labelSteps: [LabelStep]?
        public var commentId: Int?
        public var threadId: String?
        public var resolved: Bool?
        public var repository: String?
        public var userId: Int?
        public var commitId: String?
        public var state: String?
        public var pullNodeId: String?
        public var viewerNodeId: String?
        public var readyOutcome: String?
    }

    public struct Failure: Hashable, Codable, Sendable {
        public var code: String
        public var message: String

        public init(code: String, message: String) {
            self.code = code
            self.message = message
        }
    }

    static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    static let encoder: JSONEncoder = {
        let e = JSONEncoder()
        e.keyEncodingStrategy = .convertToSnakeCase
        e.outputFormatting = .sortedKeys
        return e
    }()
}

public extension GitHub {
    struct Label: Codable, Equatable, Identifiable, Sendable {
        public var name: String
        public var color: String?
        public var description: String?

        public var id: String {
            name
        }

        public init(name: String, color: String? = nil, description: String? = nil) {
            self.name = name
            self.color = color
            self.description = description
        }
    }

    struct LabelPage: Decodable, Sendable {
        public let labels: [Label]
        public let nextPage: Int?
    }

    struct LabelStep: Hashable, Codable, Sendable {
        public var action: String
        public var names: [String]
        public var phase: String
        public var error: Failure?
    }

    struct Page: Decodable, Sendable {
        public var repository: String
        public var kind: Kind
        public var state: String
        public var page: Int
        public var next: Int?
        public var items: [Item]
        /// A warm list only (docs/http-api.md): `warm`, `live`, or
        /// `loading`, which has no rows yet and is not an empty list.
        public var source: String?
        public var fetchedAt: String?
        /// The version of page 1's rows and continuation; a tail echoes it.
        public var revision: String?
        public var stale: Bool?
        public var checking: Bool?
        /// The live run a later page continues, passed back unchanged.
        public var paging: String?
        /// On a warm page 1: whether the saved page had a continuation.
        /// Nil on a loading reply, and from a server before #1686. A
        /// hint only: it never authorizes paging.
        public var hasMore: Bool?

        public init(
            repository: String, kind: Kind, state: String, page: Int, next: Int?, items: [Item],
            source: String? = nil, fetchedAt: String? = nil, revision: String? = nil, stale: Bool? = nil,
            checking: Bool? = nil, paging: String? = nil, hasMore: Bool? = nil
        ) {
            self.repository = repository
            self.kind = kind
            self.state = state
            self.page = page
            self.next = next
            self.items = items
            self.source = source
            self.fetchedAt = fetchedAt
            self.revision = revision
            self.stale = stale
            self.checking = checking
            self.paging = paging
            self.hasMore = hasMore
        }
    }
}

public extension EvClient {
    private func github<T: Decodable>(
        _ path: String, query: [URLQueryItem] = [], method: String = "GET", body: Data? = nil, as _: T.Type
    ) async throws -> T {
        try await send(
            request("/v1/github" + path, method: method, query: query, body: body), as: T.self, decoder: GitHub.decoder
        )
    }

    private static func repo(_ repository: GitHub.Repository) -> String {
        "/repos/\(repository.owner)/\(repository.name)"
    }

    /// `GET /v1/github`: whose account the server uses, and its repositories.
    func githubConnection() async throws -> GitHub.Connection {
        try await github("", as: GitHub.Connection.self)
    }

    /// Unknown when the paired server or its GitHub credential lacks counts.
    func githubRepository(
        _ repository: GitHub.Repository, view: GitHub.RepositoryView? = nil
    ) async throws -> GitHub.RepositoryInfo {
        let query = view.map { [URLQueryItem(name: "view", value: $0.rawValue)] } ?? []
        return try await github(Self.repo(repository), query: query, as: GitHub.RepositoryInfo.self)
    }

    /// Reads one page from the paired server's repository label catalog.
    func githubLabels(_ repository: GitHub.Repository, page: Int) async throws -> GitHub.LabelPage {
        try await github(
            Self.repo(repository) + "/labels", query: [URLQueryItem(name: "page", value: String(page))],
            as: GitHub.LabelPage.self
        )
    }

    /// Reads one bounded image batch from the current GitHub discussion source.
    func githubImagePreviews(
        _ repository: GitHub.Repository, kind: GitHub.Kind, number: Int,
        source: GitHubImageSource, assets: [String], proof: GitHubImageProof
    ) async throws -> GitHubImageBatch {
        struct Request: Encodable {
            let pull: Bool
            let number: Int
            let source: GitHubImageSource.Kind
            let sourceId: Int?
            let assets: [String]
            let proof: GitHubImageProof

            enum CodingKeys: String, CodingKey {
                case pull, number, source, assets, proof
                case sourceId = "source_id"
            }
        }
        let bytes = try JSONEncoder().encode(Request(
            pull: kind == .pull, number: number, source: source.kind, sourceId: source.id, assets: assets, proof: proof
        ))
        let path = "/v1/github" + Self.repo(repository) + "/image-previews"
        return try await send(
            request(path, method: "POST", body: bytes, contentType: "application/json"),
            as: GitHubImageBatch.self, decoder: GitHub.decoder
        )
    }

    /// Uploads image bytes and returns the repository-scoped GitHub asset.
    func githubUploadImage(_ repository: GitHub.Repository, bytes: Data) async throws -> GitHub.ImageUpload {
        let path = "/v1/github" + Self.repo(repository) + "/images"
        return try await send(
            request(path, method: "POST", body: bytes, contentType: "application/octet-stream"),
            as: GitHub.ImageUpload.self, decoder: GitHub.decoder
        )
    }

    /// One page of issues or pull requests; `page` is the cursor a page
    /// gave as `next`. `warm` asks for the warm open pull request list:
    /// `refresh` revalidates its page 1, and a later page passes the
    /// `paging` of the live page 1 it continues.
    func githubList(
        _ repository: GitHub.Repository, kind: GitHub.Kind, state: String, page: Int,
        warm: Bool = false, refresh: Bool = false, paging: String? = nil
    ) async throws -> GitHub.Page {
        let path = Self.repo(repository) + (kind == .issue ? "/issues" : "/pulls")
        var query = [URLQueryItem(name: "state", value: state), URLQueryItem(name: "page", value: String(page))]
        if warm {
            query.append(URLQueryItem(name: "warm", value: "1"))
            if refresh {
                query.append(URLQueryItem(name: "refresh", value: "1"))
            }
            if let paging {
                query.append(URLQueryItem(name: "paging", value: paging))
            }
        }
        return try await github(path, query: query, as: GitHub.Page.self)
    }

    func githubDetail(_ repository: GitHub.Repository, kind: GitHub.Kind, number: Int) async throws -> GitHub.Detail {
        let path = Self.repo(repository) + (kind == .issue ? "/issues/\(number)" : "/pulls/\(number)")
        return try await github(path, query: [URLQueryItem(name: "refresh_viewer", value: "1")], as: GitHub.Detail.self)
    }

    /// One page of the files a pull request changes, with their patches.
    func githubPullFiles(_ repository: GitHub.Repository, pull: Int, page: Int = 1) async throws -> GitHub.PullFiles {
        try await github(
            Self.repo(repository) + "/pulls/\(pull)/files",
            query: [URLQueryItem(name: "page", value: String(page))], as: GitHub.PullFiles.self
        )
    }

    func githubChecks(_ repository: GitHub.Repository, pull: Int) async throws -> GitHub.Checks {
        try await github(Self.repo(repository) + "/pulls/\(pull)/checks", as: GitHub.Checks.self)
    }

    func githubJob(_ repository: GitHub.Repository, job: Int) async throws -> GitHub.JobDetail {
        try await github(Self.repo(repository) + "/jobs/\(job)", as: GitHub.JobDetail.self)
    }

    /// A segment of a job's log; without `offset`, the one above its
    /// first error line.
    func githubLog(_ repository: GitHub.Repository, job: Int, offset: Int? = nil) async throws -> GitHub.Log {
        try await github(
            Self.repo(repository) + "/jobs/\(job)/log",
            query: offset.map { [URLQueryItem(name: "offset", value: String($0))] } ?? [],
            as: GitHub.Log.self
        )
    }

    /// Sends a write, or observes the one sent before under its id.
    func githubSubmit(_ repository: GitHub.Repository, _ operation: GitHub.Operation) async throws -> GitHub
        .OperationStatus
    {
        let body = try GitHub.encoder.encode(operation)
        return try await github(
            Self.repo(repository) + "/operations", method: "POST", body: body, as: GitHub.OperationStatus.self
        )
    }

    /// Whether the account may mark the pull request ready, read apart
    /// from the detail so reading a draft never waits on it.
    func githubPullReady(_ repository: GitHub.Repository, number: Int) async throws -> GitHub.ReadyCheck {
        try await github(Self.repo(repository) + "/pulls/\(number)/ready", as: GitHub.ReadyCheck.self)
    }

    /// Inspect a Ready operation without dispatching a queued write.
    func githubReadyStatus(_ id: String) async throws -> GitHub.OperationStatus {
        try await github("/operations/\(id)/ready-status", as: GitHub.OperationStatus.self)
    }

    /// What became of a write; an unknown outcome is looked for again.
    func githubOperation(_ id: String) async throws -> GitHub.OperationStatus {
        try await github("/operations/\(id)", as: GitHub.OperationStatus.self)
    }
}
