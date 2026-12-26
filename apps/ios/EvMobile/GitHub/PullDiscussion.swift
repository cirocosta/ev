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
        if let existing = pullDiscussions[key] {
            return existing
        }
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
        var reservations: [Int: String] = [:]
        var busy: Set<String> = []
        var snapshot: JournalSnapshot?
        var uncertain: [String: Pending] = [:]
        let writer: JournalWriter

        init(file: URL, beforeAdmission: (@Sendable () throws -> Void)?) {
            writer = JournalWriter(file: file, beforeAdmission: beforeAdmission)
        }

        @ObservationIgnored private var reading: Task<JournalSnapshot?, Never>?
        @ObservationIgnored private var readingEpoch: Int?

        func read() async -> JournalSnapshot? {
            let epoch = value
            if let reading, readingEpoch == epoch {
                return await reading.value
            }
            let task = Task { [writer] in try? await writer.read() }
            reading = task
            readingEpoch = epoch
            let result = await task.value
            if readingEpoch == epoch {
                reading = nil
                readingEpoch = nil
            }
            return result
        }

        func publish(_ next: JournalSnapshot) {
            if next.order > (snapshot?.order ?? 0) {
                snapshot = next
            }
        }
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

    struct Pending: Codable, Sendable {
        let operation: GitHub.Operation
        let credential: String
        var acknowledged = false
    }

    var pending: [Pending] {
        guard let journal = journalRevision else { return [] }
        let records = journal.snapshot?.records ?? []
        return records + journal.uncertain.values.filter { entry in
            !records.contains { $0.operation.id == entry.operation.id }
        }
    }

    var busy: Set<String> {
        journalRevision?.busy ?? []
    }

    private(set) var notice: [Int: String] = [:]

    private struct WriteScope {
        let client: EvClient
        let number: Int
        let credential: String
    }

    private var writes: WriteScope?

    private static func digest(_ value: String) -> String {
        SHA256.hash(data: Data(value.utf8)).map { String(format: "%02x", $0) }.joined()
    }

    private var submit: ((GitHub.Operation) async throws -> GitHub.OperationStatus)?
    private var lookup: ((String) async throws -> GitHub.OperationStatus)?

    func configureWrites(
        client: EvClient, repository: GitHub.Repository, number: Int,
        directory: URL = URL.applicationSupportDirectory.appending(path: "thread-resolution"),
        submit: ((GitHub.Operation) async throws -> GitHub.OperationStatus)? = nil,
        lookup: ((String) async throws -> GitHub.OperationStatus)? = nil,
        beforeAdmission: (@Sendable () throws -> Void)? = nil
    ) {
        self.submit = submit ?? { try await client.githubSubmit(repository, $0) }
        self.lookup = lookup ?? { try await client.githubOperation($0) }
        let digest = Self.digest("\(client.endpoint.baseURL.absoluteString)\n\(repository.id.lowercased())\n\(number)")
        let file = directory.appending(path: "\(digest).json")
        let key = file.standardizedFileURL as NSURL
        let revision = Self.journalRevisions.object(forKey: key) ?? JournalRevision(
            file: key as URL,
            beforeAdmission: beforeAdmission
        )
        Self.journalRevisions.setObject(revision, forKey: key)
        journalRevision = revision
        writes = WriteScope(client: client, number: number, credential: Self.digest(client.endpoint.token))
    }
}

private extension PullDiscussion {
    struct JournalSnapshot: Sendable {
        let order: Int
        let records: [Pending]
    }

    actor JournalWriter {
        let file: URL
        private var order = 0

        let beforeAdmission: (@Sendable () throws -> Void)?

        init(file: URL, beforeAdmission: (@Sendable () throws -> Void)?) {
            self.file = file
            self.beforeAdmission = beforeAdmission
        }

        func admit(_ entry: Pending, root: Int) throws -> JournalSnapshot {
            try beforeAdmission?()
            #if DEBUG
                try holdFixtureAdmission()
            #endif
            return try update { records in
                guard !records.contains(where: { $0.operation.commentId == root }) else { return false }
                records.append(entry)
                return true
            }
        }

        #if DEBUG
            private func holdFixtureAdmission() throws {
                guard let path = ProcessInfo.processInfo.environment["EV_FIXTURE_JOURNAL_HOLD"],
                      !path.isEmpty else { return }
                let directory = URL(fileURLWithPath: path, isDirectory: true)
                let arm = directory.appending(path: "arm")
                guard FileManager.default.fileExists(atPath: arm.path) else { return }
                try FileManager.default.removeItem(at: arm)
                try Data().write(to: directory.appending(path: "entered"), options: .atomic)
                let release = directory.appending(path: "release")
                let clock = ContinuousClock()
                let deadline = clock.now + .seconds(45)
                while clock.now < deadline {
                    if FileManager.default.fileExists(atPath: release.path) {
                        try FileManager.default.removeItem(at: release)
                        try Data().write(to: directory.appending(path: "released"), options: .atomic)
                        return
                    }
                    Thread.sleep(forTimeInterval: 0.025)
                }
                try Data().write(to: directory.appending(path: "timed-out"), options: .atomic)
                throw URLError(.timedOut)
            }
        #endif

        func read() throws -> JournalSnapshot {
            try update { _ in false }
        }

        /// no suspension inside the transaction: a sibling cannot read a partial update.
        func update(_ change: @Sendable (inout [Pending]) -> Bool) throws -> JournalSnapshot {
            var records: [Pending]
            do {
                records = try JSONDecoder().decode([Pending].self, from: Data(contentsOf: file))
            } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                records = []
            }
            if change(&records) {
                try FileManager.default.createDirectory(
                    at: file.deletingLastPathComponent(),
                    withIntermediateDirectories: true
                )
                try JSONEncoder().encode(records).write(to: file, options: .atomic)
            }
            order += 1
            return JournalSnapshot(order: order, records: records)
        }
    }
}

extension PullDiscussion {
    func record(root: Int, node: String? = nil) -> Pending? {
        pending.first { $0.operation.commentId == root && (node == nil || $0.operation.threadId == node) }
    }

    func intent(root: Int, target: GitHub.ResolutionTarget?) -> Intent? {
        guard writes != nil, let revision = eligibleRevision, let target,
              journalRevision?.reservations[root] == nil, record(root: root, node: nil) == nil,
              let thread = shown.value?.threads?.first(where: { $0.id == root }),
              thread.resolutionTarget == target, let desired = target.desiredState(from: thread.resolved, root: root)
        else { return nil }
        return Intent(
            revision: revision,
            journalRevision: readJournalRevision,
            root: root,
            target: target,
            desired: desired
        )
    }

    func send(_ intent: Intent, placementIsCurrent: () -> Bool) async {
        guard placementIsCurrent(), self.intent(root: intent.root, target: intent.target) == intent,
              let scope = writes, let submit, let journal = journalRevision else { return }
        let operation = GitHub.Operation.setResolution(
            number: scope.number, root: intent.root, target: intent.target, resolved: intent.desired
        )
        let entry = Pending(operation: operation, credential: scope.credential)
        guard !Task.isCancelled else { return }
        let root = intent.root
        journal.reservations[root] = operation.id
        journal.value += 1
        let epoch = journal.value
        defer {
            if journal.reservations[root] == operation.id {
                journal.reservations[root] = nil
            }
        }
        let admitted: JournalSnapshot
        do {
            admitted = try await journal.writer.admit(entry, root: root)
        } catch {
            if let evidence = try? await journal.writer.read() {
                journal.publish(evidence)
            } else {
                journal.uncertain[operation.id] = entry
            }
            journal.value += 1
            notice[root] = "Not sent: could not confirm the saved operation."
            return
        }
        journal.publish(admitted)
        guard admitted.records.contains(where: { $0.operation.id == operation.id }) else { return }
        guard !Task.isCancelled, isOwner(), writes?.client === scope.client, journalRevision === journal,
              journal.reservations[root] == operation.id, journal.value == epoch,
              shown.generation == intent.revision, placementIsCurrent()
        else {
            await discardAdmission(operation.id, from: journal)
            return
        }
        journal.busy.insert(operation.id)
        journal.reservations[root] = nil
        defer { journal.busy.remove(operation.id) }
        notice[root] = nil
        if let status = try? await submit(operation) {
            await settle(status, entry: entry)
        }
        await refresh(afterWrite: true)
    }

    private func discardAdmission(_ id: String, from journal: JournalRevision) async {
        if let cleared = try? await journal.writer.update({ records in
            records.removeAll { $0.operation.id == id }
            return true
        }) {
            journal.publish(cleared); journal.value += 1
        }
    }

    func check(_ entry: Pending) async {
        let id = entry.operation.id
        guard isOwner(), let scope = writes, let lookup, entry.credential == scope.credential,
              let journal = journalRevision, canCheck(entry),
              pending.contains(where: { $0.operation.id == id }), journal.busy.insert(id).inserted else { return }
        defer { journal.busy.remove(id) }
        if let status = try? await lookup(id) {
            await settle(status, entry: entry)
        }
        await refresh(afterWrite: true)
    }

    func canCheck(_ entry: Pending) -> Bool {
        isOwner() && writes?.credential == entry.credential && !busy.contains(entry.operation.id)
            && !((journalRevision?.reservations.values.contains(entry.operation.id)) ?? false)
    }

    private func settle(_ status: GitHub.OperationStatus, entry: Pending) async {
        let op = entry.operation
        guard isOwner(), status.id == op.id, writes?.credential == entry.credential,
              let journal = journalRevision else { return }
        let applied = status.phase == "applied" && status.receipt?.number == op.number
            && status.receipt?.commentId == op.commentId && status.receipt?.threadId == op.threadId
            && status.receipt?.resolved == op.resolved
        let terminal = applied || status.phase == "rejected"
        if terminal {
            invalidate(); journal.value += 1
        }
        if let updated = try? await journal.writer.update({ records in
            guard let index = records.firstIndex(where: {
                $0.operation == op && $0.credential == entry.credential
            }) else { return false }
            if terminal {
                records.remove(at: index)
            } else {
                records[index].acknowledged = true
            }
            return true
        }) {
            journal.publish(updated)
        }
        if isOwner(), status.phase == "rejected", let root = op.commentId {
            notice[root] = status.error?.message ?? "The owner refused the change."
        }
    }
}

extension PullDiscussion {
    private func invalidate() {
        let next = shown.begin()
        if reading != nil {
            followUp = next
        }
    }

    var ownerIsCurrent: Bool {
        isOwner()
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
                do {
                    result = try await .success(fetch())
                } catch {
                    result = .failure(error)
                }
                let snapshot = await journalRevision?.read()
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
                publishRead(result, revision: revision, snapshot: snapshot, journalAtStart: journalAtStart)
                break
            }
            reading = nil
            followUp = nil
        }
        reading = task
        await task.value
    }

    private func publishRead(
        _ result: Result<GitHub.Detail, Error>, revision: Int, snapshot: JournalSnapshot?, journalAtStart: Int?
    ) {
        let displayed = result.map { detail in
            if let snapshot, let journal = journalRevision {
                journal.publish(snapshot); journal.uncertain.removeAll()
            }
            var detail = detail
            merges.observe(detail.item)
            detail.item = merges.shown(detail.item)
            return detail
        }
        guard shown.apply(revision, displayed) else { return }
        switch displayed {
        case .success:
            placementInvalidated = false
            readJournalRevision = snapshot == nil ? nil : journalAtStart
            receipt = revision
        case let .failure(error):
            if (error as? EvError)?.status == 409 || GitHub.Retained<GitHub.Detail>.loses(error) {
                placementInvalidated = true
                receipt = nil
            }
        }
    }
}
