import CryptoKit
import EvKit
import Foundation
import Observation

/// The operations on nonblocking question cards that are on their way
/// (#1890): one small file per card, written before the request leaves.
/// A lost reply or a relaunch sends the same request again, and the owner
/// answers with the first receipt; nothing is ever sent as a new message.
actor AsyncOperations {
    static let shared = AsyncOperations(directory: URL.applicationSupportDirectory.appending(path: "async-questions"))

    private struct Kept: Codable {
        let server: URL
        let session: String
        /// The pairing it was kept under (`Endpoint.pairing`): a record of
        /// another pairing at the same address is never sent.
        let pairing: String
        let request: AsyncRequest
    }

    private let directory: URL

    init(directory: URL) {
        self.directory = directory
    }

    /// Keeps `request` unless its card already has one kept, and returns
    /// the one kept: one card never holds two operation ids at once. On
    /// disk when it returns, or it throws and nothing may be sent.
    func claim(_ request: AsyncRequest, for ref: SessionRef, pairing: String) throws -> AsyncRequest {
        if let kept = kept(request.target.question, ref, pairing) {
            return kept
        }
        try write(request, for: ref, pairing: pairing)
        return request
    }

    /// The same operation, now taking control with itself, written only
    /// while the card's file still holds that operation as it was sent: a
    /// late refusal never brings back a settled record or replaces a newer
    /// operation. Returns whether it was written; only then is it resent.
    func replace(_ sent: AsyncRequest, with taking: AsyncRequest, for ref: SessionRef, pairing: String) throws -> Bool {
        guard sent.operationID == taking.operationID, kept(sent.target.question, ref, pairing) == sent else {
            return false
        }
        try write(taking, for: ref, pairing: pairing)
        return true
    }

    /// Every operation kept for the session under this pairing.
    func pending(_ ref: SessionRef, pairing: String) -> [AsyncRequest] {
        let folder = folder(for: ref, pairing: pairing)
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        return files.sorted { $0.lastPathComponent < $1.lastPathComponent }.compactMap { read($0, ref, pairing) }
    }

    /// Only while the file still holds that operation, not a newer one.
    func settle(_ request: AsyncRequest, at ref: SessionRef, pairing: String) {
        guard kept(request.target.question, ref, pairing)?.operationID == request.operationID else { return }
        try? FileManager.default.removeItem(at: file(for: ref, pairing: pairing, question: request.target.question))
    }

    private func kept(_ question: String, _ ref: SessionRef, _ pairing: String) -> AsyncRequest? {
        read(file(for: ref, pairing: pairing, question: question), ref, pairing)
    }

    private func read(_ file: URL, _ ref: SessionRef, _ pairing: String) -> AsyncRequest? {
        guard let data = try? Data(contentsOf: file), let kept = try? JSONDecoder().decode(Kept.self, from: data),
              kept.server == ref.server, kept.session == ref.id, kept.pairing == pairing
        else { return nil }
        return kept.request
    }

    private func write(_ request: AsyncRequest, for ref: SessionRef, pairing: String) throws {
        let kept = Kept(server: ref.server, session: ref.id, pairing: pairing, request: request)
        try FileManager.default.createDirectory(
            at: folder(for: ref, pairing: pairing),
            withIntermediateDirectories: true
        )
        let file = file(for: ref, pairing: pairing, question: request.target.question)
        try JSONEncoder().encode(kept).write(to: file, options: .atomic)
    }

    /// One folder per pairing and session: a card kept under one pairing
    /// is never the file another pairing writes.
    private func folder(for ref: SessionRef, pairing: String) -> URL {
        let digest = SHA256.hash(data: Data("\(ref.server.absoluteString)\n\(ref.id)\n\(pairing)".utf8))
        return directory.appending(path: digest.withUnsafeBytes(Hex.encode))
    }

    private func file(for ref: SessionRef, pairing: String, question: String) -> URL {
        // a question id is 32 hex: never another path.
        folder(for: ref, pairing: pairing).appending(path: question.filter(\.isHexDigit) + ".json")
    }
}

/// What a person chose and wrote on one card, kept while the sheet is
/// closed and opened again.
struct AsyncDraft: Equatable {
    var chosen: [Set<Int>]
    var notes: [String]

    init(_ post: AsyncPost) {
        chosen = Array(repeating: [], count: post.questions.count)
        notes = Array(repeating: "", count: post.questions.count)
    }

    /// Options or words for each question, never both: the owner takes one.
    var replies: [Reply] {
        chosen.indices.map { Reply.async(chosen: chosen[$0], note: notes[$0]) }
    }

    var answeredAll: Bool {
        replies.allSatisfy(\.answers)
    }
}

/// The nonblocking question cards of one session page: which are folded
/// away, the drafts, and the operations in flight. Where a card stands is
/// the journal's; this holds only what this device is doing about it.
@MainActor @Observable
final class AsyncQuestions {
    enum Phase: Equatable {
        /// Reading the card's target, then keeping the request on disk.
        case preparing
        case sending(AsyncRequest)
        /// The reply was lost: Try Again sends this same request.
        case uncertain(AsyncRequest)
        /// The owner took it, from the card's state `from`; the journal's
        /// record of it may not have arrived yet.
        case accepted(AsyncRequest, from: AsyncStatus)
    }

    private(set) var phases: [String: Phase] = [:]
    /// Why the last attempt on a card did not go through.
    private(set) var notices: [String: String] = [:]
    /// Cards put away with Later: folded to a line, never answered or
    /// closed by it.
    private(set) var later: Set<String> = []
    var drafts: [String: AsyncDraft] = [:]
    /// The card whose reply sheet is open.
    var replying: AsyncPost?

    private let ref: SessionRef
    private let pairing: String
    private let store: AsyncOperations
    private let detail: (String) async throws -> AsyncQuestionDetail
    private let operate: (AsyncRequest) async throws -> AsyncReceipt
    private let newID: () -> String

    init(
        ref: SessionRef, pairing: String, store: AsyncOperations,
        detail: @escaping (String) async throws -> AsyncQuestionDetail,
        operate: @escaping (AsyncRequest) async throws -> AsyncReceipt,
        newID: @escaping () -> String = EvID.make
    ) {
        self.ref = ref
        self.pairing = pairing
        self.store = store
        self.detail = detail
        self.operate = operate
        self.newID = newID
    }

    convenience init(client: EvClient, session: String, store: AsyncOperations = .shared) {
        self.init(
            ref: SessionRef(server: client.endpoint.baseURL, id: session), pairing: client.endpoint.pairing,
            store: store,
            detail: { try await client.question(session, id: $0) },
            operate: { try await client.questionOperation($0) }
        )
    }

    // MARK: folding away

    func putAway(_ question: String) {
        later.insert(question)
    }

    func bringBack(_ question: String) {
        later.remove(question)
    }

    // MARK: operations

    /// Sends the person's answer under a new operation id, on disk before
    /// it leaves.
    func reply(_ post: AsyncPost, answers: [Reply]) async {
        await start(post.id, from: .open) { .reply(answers) }
    }

    /// Queues the saved answer again after the owner set it aside.
    func resume(_ question: String, attempt: String) async {
        await start(question, from: .deliveryInterrupted) { .resume(interruptedInput: attempt) }
    }

    /// Ends a card without an answer.
    func close(_ question: String, from status: AsyncStatus) async {
        await start(question, from: status) { .close }
    }

    /// Sends again, exactly, what an earlier attempt or launch left kept.
    func retry(_ question: String) async {
        guard case let .uncertain(request) = phases[question] else { return }
        await deliver(request)
    }

    /// Sends whatever is kept for this session and not on its way: after
    /// a relaunch or a reconnect, a reply whose receipt was lost is
    /// recovered under its own operation id, never sent anew.
    func recover() async {
        for request in await store.pending(ref, pairing: pairing) {
            switch phases[request.target.question] {
            case .preparing?, .sending?: continue
            default: await deliver(request)
            }
        }
    }

    /// Whether a card may start an operation now.
    func idle(_ question: String) -> Bool {
        switch phases[question] {
        case .preparing?, .sending?, .uncertain?: false
        case .accepted?, nil: true
        }
    }

    private func start(_ question: String, from status: AsyncStatus, action: () -> AsyncAction) async {
        guard idle(question) else { return }
        let action = action()
        // claimed before the first suspension: a second tap meanwhile
        // finds the card busy.
        phases[question] = .preparing
        notices[question] = nil
        let target: AsyncTarget
        do {
            // the owner's own name for the card, sent back verbatim.
            let read = try await detail(question)
            guard read.card.status == status else {
                phases[question] = nil
                notices[question] = Self.moved
                return
            }
            target = read.target
        } catch {
            phases[question] = nil
            notices[question] = Self.saying(error) ?? "The question could not be read. Nothing was sent."
            return
        }
        let request = AsyncRequest(target: target, operationID: newID(), action: action)
        let kept: AsyncRequest
        do {
            kept = try await store.claim(request, for: ref, pairing: pairing)
        } catch {
            phases[question] = nil
            notices[question] = "The reply could not be saved. Nothing was sent."
            return
        }
        // another page of this session kept its own first: that one is
        // the card's operation, recovered rather than doubled.
        await deliver(kept, from: kept == request ? status : nil)
    }

    private func deliver(_ request: AsyncRequest, from status: AsyncStatus? = nil) async {
        let question = request.target.question
        phases[question] = .sending(request)
        do {
            _ = try await operate(request)
            await store.settle(request, at: ref, pairing: pairing)
            phases[question] = .accepted(request, from: status ?? Self.before(request.action))
            notices[question] = nil
            if case .reply = request.action {
                drafts[question] = nil
            }
        } catch let error as EvError
            where error.status == 409 && error.code == "not_controller" && !request.takeControl
        {
            // nothing was admitted: the same operation goes again, taking
            // control with itself alone (#1500), kept that way first.
            var taking = request
            taking.takeControl = true
            let won: Bool
            do {
                won = try await store.replace(request, with: taking, for: ref, pairing: pairing)
            } catch {
                phases[question] = .uncertain(request)
                notices[question] = Self.unconfirmed
                return
            }
            // another path settled this operation, or a newer one holds
            // the card: that one speaks for it, and nothing is resent.
            guard won else {
                if phases[question] == .sending(request) {
                    phases[question] = nil
                }
                return
            }
            await deliver(taking, from: status)
        } catch let error as EvError where error.isRefusal {
            // refused: nothing was admitted under this id.
            await store.settle(request, at: ref, pairing: pairing)
            phases[question] = nil
            notices[question] = Self.saying(error)
        } catch {
            phases[question] = .uncertain(request)
            notices[question] = Self.unconfirmed
        }
    }

    /// The state a card leaves with an action: what an accepted one that
    /// the journal does not show yet still reads as.
    private static func before(_ action: AsyncAction) -> AsyncStatus {
        switch action {
        case .reply: .open
        case .resume: .deliveryInterrupted
        case .close: .open
        }
    }

    static let unconfirmed = "The reply was lost, so it may have arrived. Try Again checks without sending it twice."
    static let moved = "This question changed elsewhere. Nothing was sent."

    static func saying(_ error: Error) -> String? {
        if let e = error as? EvError, e.refusesControl {
            return SessionModel.controlRefusal
        }
        if let e = error as? EvError, e.status == 409, e.code == "conflict" {
            return "The question was answered or closed elsewhere. Nothing was sent."
        }
        return ErrorText(error)?.summary
    }
}
