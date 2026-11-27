import CryptoKit
import EvKit
import Foundation
import Observation

struct PullDiscussionKey: Hashable {
    let owner: UUID
    let repository: String
    let number: Int
}

extension SessionsModel {
    func pullDiscussion(client: EvClient, repository: GitHub.Repository, number: Int) -> PullDiscussion {
        let key = PullDiscussionKey(owner: client.cacheScope, repository: repository.id.lowercased(), number: number)
        if let existing = pullDiscussions[key] { return existing }
        let discussion = PullDiscussion(fetch: {
            let fresh = try await client.githubDetail(repository, kind: .pull, number: number)
            guard fresh.item.number == number else {
                throw EvError(status: 0, code: "", message: "The server answered about another item")
            }
            return fresh
        }, isOwner: { [weak self] in
            self?.machines.contains { $0.client === client } == true
        })
        discussion.configureWrites(client: client, repository: repository, number: number)
        pullDiscussions[key] = discussion
        return discussion
    }
}

/// Both destinations subscribe to this owner-bound receipt. A view's task
/// may stop waiting without cancelling the owner's read.
@MainActor @Observable
final class PullDiscussion {
    private(set) var shown = GitHub.Retained<GitHub.Detail>()
    private(set) var receipt: Int?
    private(set) var placementInvalidated = false
    private var merges = GitHub.MergeEvidence()

    func ownerEvidenceChanged() {
        invalidate()
    }
    private let fetch: () async throws -> GitHub.Detail
    private let isOwner: () -> Bool
    @ObservationIgnored private var reading: Task<Void, Never>?
    @ObservationIgnored private var followUp: Int?

    init(fetch: @escaping () async throws -> GitHub.Detail, isOwner: @escaping () -> Bool) {
        self.fetch = fetch
        self.isOwner = isOwner
    }

    @MainActor @Observable
    fileprivate final class JournalRevision {
        var value = 0
    }

    private static let journalRevisions = NSMapTable<NSURL, JournalRevision>.strongToWeakObjects()
    private var journalRevision: JournalRevision?
    private var readJournalRevision: Int?

    struct Intent: Equatable {
        let revision: Int
        let journalRevision: Int?
        let root: Int
        let target: GitHub.ResolutionTarget
        let desired: Bool
    }

    struct Pending: Codable {
        let operation: GitHub.Operation
        let credential: String
        var acknowledged = false
    }

    private(set) var pending: [Pending] = []
    private(set) var busy: Set<String> = []
    private(set) var notice: [Int: String] = [:]
    private var writes: (EvClient, GitHub.Repository, Int, URL, String)?

    private static func digest(_ value: String) -> String {
        SHA256.hash(data: Data(value.utf8)).map { String(format: "%02x", $0) }.joined()
    }

    private var submit: ((GitHub.Operation) async throws -> GitHub.OperationStatus)?
    private var lookup: ((String) async throws -> GitHub.OperationStatus)?

    func configureWrites(
        client: EvClient, repository: GitHub.Repository, number: Int,
        directory: URL = URL.applicationSupportDirectory.appending(path: "thread-resolution"),
        submit: ((GitHub.Operation) async throws -> GitHub.OperationStatus)? = nil,
        lookup: ((String) async throws -> GitHub.OperationStatus)? = nil
    ) {
        self.submit = submit ?? { try await client.githubSubmit(repository, $0) }
        self.lookup = lookup ?? { try await client.githubOperation($0) }
        let key = Self.digest("\(client.endpoint.baseURL.absoluteString)\n\(repository.id.lowercased())\n\(number)")
        let file = directory.appending(path: "\(key).json")
        do {
            do { pending = try JSONDecoder().decode([Pending].self, from: Data(contentsOf: file)) }
            catch let error as CocoaError where error.code == .fileReadNoSuchFile { }
            let key = file as NSURL
            let revision = Self.journalRevisions.object(forKey: key) ?? JournalRevision()
            Self.journalRevisions.setObject(revision, forKey: key)
            journalRevision = revision
            writes = (client, repository, number, file, Self.digest(client.endpoint.token))
        } catch {
            // unreadable evidence must not permit another send.
        }
    }

    private func readJournal(_ file: URL) throws -> [Pending] {
        do { return try JSONDecoder().decode([Pending].self, from: Data(contentsOf: file)) }
        catch let error as CocoaError where error.code == .fileReadNoSuchFile { return [] }
    }

    private func save(_ records: [Pending], to file: URL) throws {
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONEncoder().encode(records).write(to: file, options: .atomic)
        pending = records
    }

    func record(root: Int, node: String?) -> Pending? {
        pending.first { $0.operation.commentId == root && (node == nil || $0.operation.threadId == node) }
    }

    func intent(root: Int, target: GitHub.ResolutionTarget?) -> Intent? {
        guard writes != nil, let revision = eligibleRevision, let target,
              record(root: root, node: target.threadId) == nil,
              let thread = shown.value?.threads?.first(where: { $0.id == root }),
              thread.resolutionTarget == target, let desired = target.desiredState(from: thread.resolved, root: root)
        else { return nil }
        return Intent(revision: revision, journalRevision: readJournalRevision, root: root, target: target, desired: desired)
    }

    func send(_ intent: Intent, placementIsCurrent: () -> Bool) async {
        guard placementIsCurrent(), self.intent(root: intent.root, target: intent.target) == intent,
              let (_, _, number, file, credential) = writes, let submit else { return }
        let operation = GitHub.Operation.setResolution(
            number: number, root: intent.root, target: intent.target, resolved: intent.desired
        )
        let entry = Pending(operation: operation, credential: credential)
        do {
            // Boards may coexist. Read and update without suspending on the main actor.
            pending = try readJournal(file)
            guard record(root: intent.root, node: intent.target.threadId) == nil else { return }
            try save(pending + [entry], to: file)
            journalRevision?.value += 1
        }
        catch { notice[intent.root] = "Not sent: could not save the operation."; return }
        invalidate()
        notice[intent.root] = nil
        busy.insert(operation.id)
        defer { busy.remove(operation.id) }
        if let status = try? await submit(operation) { settle(status, entry: entry) }
        await refresh(afterWrite: true)
    }

    func check(_ entry: Pending) async {
        let id = entry.operation.id
        guard isOwner(), let (_, _, _, _, credential) = writes, let lookup, entry.credential == credential,
              pending.contains(where: { $0.operation.id == id }), busy.insert(id).inserted else { return }
        defer { busy.remove(id) }
        if let status = try? await lookup(id) { settle(status, entry: entry) }
        await refresh(afterWrite: true)
    }

    func canCheck(_ entry: Pending) -> Bool {
        isOwner() && writes?.4 == entry.credential && !busy.contains(entry.operation.id)
    }

    private func settle(_ status: GitHub.OperationStatus, entry: Pending) {
        let op = entry.operation
        guard isOwner(), status.id == op.id, let (_, _, _, file, _) = writes,
              var records = try? readJournal(file) else { return }
        pending = records
        guard let index = records.firstIndex(where: { $0.operation.id == op.id }) else { return }
        let applied = status.phase == "applied" && status.receipt?.number == op.number
            && status.receipt?.commentId == op.commentId && status.receipt?.threadId == op.threadId
            && status.receipt?.resolved == op.resolved
        if applied || status.phase == "rejected" {
            invalidate()
            records.remove(at: index)
            if status.phase == "rejected", let root = op.commentId {
                notice[root] = status.error?.message ?? "The owner refused the change."
            }
        } else {
            records[index].acknowledged = true
        }
        if (try? save(records, to: file)) != nil, applied || status.phase == "rejected" {
            journalRevision?.value += 1
        }
    }

    private func invalidate() {
        let next = shown.begin()
        if reading != nil { followUp = next }
    }

    var eligibleRevision: Int? {
        isOwner() && shown.isCurrent && receipt == shown.generation
            && readJournalRevision == journalRevision?.value ? receipt : nil
    }

    func open() async {
        if let reading {
            await reading.value
        } else if receipt == nil {
            await refresh()
        }
    }

    func refresh(afterWrite: Bool = false) async {
        guard isOwner() else { return }
        if let reading {
            if afterWrite, followUp == nil {
                followUp = shown.begin()
            }
            await reading.value
            return
        }
        let first = shown.begin()
        let task = Task {
            var revision = first
            var retriedJournalChange = false
            while isOwner() {
                let journalAtStart = journalRevision?.value
                let result: Result<GitHub.Detail, Error>
                do { result = try await .success(fetch()) }
                catch { result = .failure(error) }
                guard isOwner() else { break }
                if let next = followUp {
                    followUp = nil
                    revision = next
                    continue
                }
                guard journalAtStart == journalRevision?.value else {
                    if retriedJournalChange {
                        shown.apply(revision, .failure(EvError(
                            status: 0, code: "", message: "Review threads changed during the refresh. Try again."
                        )))
                        break
                    }
                    retriedJournalChange = true
                    continue
                }
                let displayed = result.flatMap { detail -> Result<GitHub.Detail, Error> in
                    if let file = writes?.3 {
                        do { pending = try readJournal(file) }
                        catch { return .failure(error) }
                    }
                    var detail = detail
                    merges.observe(detail.item)
                    detail.item = merges.shown(detail.item)
                    return .success(detail)
                }
                if shown.apply(revision, displayed) {
                    switch displayed {
                    case .success:
                        placementInvalidated = false
                        readJournalRevision = journalAtStart
                        receipt = revision
                    case let .failure(error):
                        if (error as? EvError)?.status == 409 || GitHub.Retained<GitHub.Detail>.loses(error) {
                            placementInvalidated = true
                            receipt = nil
                        }
                    }
                }
                break
            }
            reading = nil
            followUp = nil
        }
        reading = task
        await task.value
    }
}
