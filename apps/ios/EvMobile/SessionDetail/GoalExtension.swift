import CryptoKit
import EvKit
import Foundation
import Observation

/// One `goal.extend` as it is sent, pinned to the snapshot the person
/// reviewed (#1866). It is kept on disk before it leaves, so a lost
/// reply or a relaunch sends the same operation again and gets the
/// first receipt back, never a second continuation.
struct GoalExtensionRequest: Codable, Equatable {
    let goalID: String
    let revision: UInt64
    let additionalTurns: UInt32
    let operationID: String
    /// The limit as shown, and the one asked for: for the words only;
    /// the owner computes the new limit itself.
    let fromLimit: UInt32
    var toLimit: UInt32 {
        fromLimit + additionalTurns
    }
}

/// The extensions on their way, one small file per session, written
/// before the command leaves. An actor, so writes never overlap.
actor GoalExtensions {
    static let shared = GoalExtensions(directory: URL.applicationSupportDirectory.appending(path: "goal-extensions"))

    private struct Kept: Codable {
        let server: URL
        let session: String
        let request: GoalExtensionRequest
    }

    private let directory: URL
    /// Awaited before a claim looks at the disk; tests hold a save here.
    private let hold: @Sendable () async -> Void

    init(directory: URL, hold: @escaping @Sendable () async -> Void = {}) {
        self.directory = directory
        self.hold = hold
    }

    /// Keeps `request` unless the session already has one kept, and
    /// returns the one kept: two pages of one session never hold two
    /// ids for it. On disk when it returns, or it throws and nothing may
    /// be sent.
    func claim(_ request: GoalExtensionRequest, for ref: SessionRef) async throws -> GoalExtensionRequest {
        await hold()
        // no suspension from here to the write: on this actor the look
        // and the write are one step, so no other claim comes between.
        if let kept = pending(ref) {
            return kept
        }
        let data = try JSONEncoder().encode(Kept(server: ref.server, session: ref.id, request: request))
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try data.write(to: file(for: ref), options: .atomic)
        return request
    }

    func pending(_ ref: SessionRef) -> GoalExtensionRequest? {
        guard let data = try? Data(contentsOf: file(for: ref)),
              let kept = try? JSONDecoder().decode(Kept.self, from: data),
              kept.server == ref.server, kept.session == ref.id
        else { return nil }
        return kept.request
    }

    /// Only while the file still holds that operation, not a newer one.
    func settle(_ operationID: String, at ref: SessionRef) {
        guard pending(ref)?.operationID == operationID else { return }
        try? FileManager.default.removeItem(at: file(for: ref))
    }

    private func file(for ref: SessionRef) -> URL {
        let digest = SHA256.hash(data: Data("\(ref.server.absoluteString)\n\(ref.id)".utf8))
        return directory.appending(path: digest.withUnsafeBytes(Hex.encode) + ".json")
    }
}

/// Adding turns to a Goal its turn limit stopped: offered only when the
/// owner says `goal-extend-v1` and its eligibility snapshot says yes,
/// never from `.spent` alone, which a spent token ceiling shares.
@MainActor @Observable
final class GoalExtension {
    struct Offer: Equatable {
        let goalID: String
        let revision: UInt64
        let limit: UInt32
        let used: UInt32
        let turns: ClosedRange<UInt32>

        /// What the stepper starts at: a few turns, within the range.
        var suggested: UInt32 {
            min(max(4, turns.lowerBound), turns.upperBound)
        }
    }

    enum Phase: Equatable {
        case checking
        /// Nothing to offer or say: no Goal, not turn-limited, or the
        /// owner could not be asked.
        case hidden
        /// The owner predates the command; editing then resuming is not
        /// the same thing, so nothing stands in for it.
        case upgrade
        case offer(Offer)
        case unavailable(GoalExtendReason?)
        /// Confirmed and being written to disk: a second confirmation
        /// finds this, not the offer, and makes no second id.
        case saving(GoalExtensionRequest)
        case sending(GoalExtensionRequest)
        /// The reply was lost: Try Again sends this same operation.
        case uncertain(GoalExtensionRequest)
        case raised(UInt32)
    }

    private(set) var phase: Phase = .checking {
        didSet { changes &+= 1 }
    }

    /// Counts changes of `phase`: a read that began before one never
    /// publishes over it.
    @ObservationIgnored private var changes = 0
    /// What the last attempt said, shown above what is offered now.
    private(set) var notice: String?

    private let ref: SessionRef
    private let store: GoalExtensions
    private let capabilities: () async throws -> [String]
    private let preview: () async throws -> GoalExtensionPreview
    private let extend: (GoalExtensionRequest) async throws -> EvClient.CommandReceipt

    init(
        ref: SessionRef, store: GoalExtensions,
        capabilities: @escaping () async throws -> [String],
        preview: @escaping () async throws -> GoalExtensionPreview,
        extend: @escaping (GoalExtensionRequest) async throws -> EvClient.CommandReceipt
    ) {
        self.ref = ref
        self.store = store
        self.capabilities = capabilities
        self.preview = preview
        self.extend = extend
    }

    convenience init(client: EvClient, session: String, store: GoalExtensions = .shared) {
        self.init(
            ref: SessionRef(server: client.endpoint.baseURL, id: session), store: store,
            capabilities: { try await client.info().capabilities },
            preview: { try await client.goalExtensionPreview(session) },
            extend: { r in
                try await client.extendGoal(
                    session, goalID: r.goalID, revision: r.revision,
                    additionalTurns: r.additionalTurns, operationID: r.operationID
                )
            }
        )
    }

    /// Reads what to offer: an operation kept from before comes first,
    /// since it may already be admitted.
    func load() async {
        guard !inFlight else { return }
        let seen = changes
        // each answer is published only if nothing moved the phase while
        // it was awaited: a save, a send or a receipt outranks a read.
        func publish(_ next: Phase) {
            if changes == seen {
                phase = next
            }
        }
        if let kept = await store.pending(ref) {
            return publish(.uncertain(kept))
        }
        guard let capabilities = try? await capabilities() else {
            return publish(.hidden)
        }
        guard capabilities.contains(Command.goalExtendCapability) else {
            return publish(.upgrade)
        }
        guard let snapshot = try? await preview() else {
            return publish(.hidden)
        }
        publish(Self.phase(of: snapshot))
    }

    nonisolated static func phase(of snapshot: GoalExtensionPreview) -> Phase {
        if let turns = snapshot.additionalTurns, let goalID = snapshot.goalID, let revision = snapshot.revision,
           let limit = snapshot.turnLimit
        {
            return .offer(Offer(
                goalID: goalID, revision: revision, limit: limit, used: snapshot.turnsUsed ?? limit, turns: turns
            ))
        }
        switch snapshot.refusal {
        case .noGoal, .notTurnLimited: return .hidden
        case let reason: return .unavailable(reason)
        }
    }

    /// Sends one extension of the offer shown, under a new operation id
    /// that is on disk before it leaves.
    func raise(by turns: UInt32, of offer: Offer) async {
        guard phase == .offer(offer), offer.turns.contains(turns) else { return }
        let request = GoalExtensionRequest(
            goalID: offer.goalID, revision: offer.revision, additionalTurns: turns,
            operationID: EvID.make(), fromLimit: offer.limit
        )
        // claimed before the first suspension: a second tap meanwhile
        // finds no offer to confirm.
        phase = .saving(request)
        let kept: GoalExtensionRequest
        do {
            kept = try await store.claim(request, for: ref)
        } catch {
            phase = .offer(offer)
            notice = "The request could not be saved. Nothing was sent."
            return
        }
        guard kept.operationID == request.operationID else {
            // another page of this session kept its own first, maybe for
            // other limits: shown to be checked, never sent from this tap.
            phase = .uncertain(kept)
            notice = Self.savedElsewhere
            return
        }
        await deliver(kept)
    }

    /// Reads a kept operation alone, whatever the Goal shows now: one
    /// admitted before a lost reply has already moved the Goal on, and
    /// only its own receipt says whether it went through.
    func recover() async {
        guard !inFlight else { return }
        let seen = changes
        guard let kept = await store.pending(ref), changes == seen else { return }
        phase = .uncertain(kept)
    }

    private var inFlight: Bool {
        switch phase {
        case .saving, .sending: true
        default: false
        }
    }

    /// Sends the kept operation again, exactly: a receipt for it comes
    /// back without a second continuation.
    func retry() async {
        guard case let .uncertain(request) = phase else { return }
        await deliver(request)
    }

    /// Lets go of a kept operation without sending it. The owner pins the
    /// Goal revision, so a later extension of a changed Goal is refused.
    func forget() async {
        guard case let .uncertain(request) = phase else { return }
        await store.settle(request.operationID, at: ref)
        notice = nil
        await load()
    }

    private func deliver(_ request: GoalExtensionRequest) async {
        phase = .sending(request)
        notice = nil
        do {
            let receipt = try await extend(request)
            guard receipt.goalExtension?.operationID == request.operationID else {
                // a reply of some other shape proves nothing: keep it.
                phase = .uncertain(request)
                notice = Self.unconfirmed
                return
            }
            await store.settle(request.operationID, at: ref)
            phase = .raised(receipt.goalExtension?.turnLimit ?? request.toLimit)
        } catch let error as EvError where error.isRefusal {
            // refused: nothing was admitted under this id.
            await store.settle(request.operationID, at: ref)
            notice = Self.saying(error)
            phase = .checking
            await load()
        } catch {
            phase = .uncertain(request)
            notice = Self.unconfirmed
        }
    }

    static let savedElsewhere = "Another request to add turns was saved first. "
        + "Check it before asking for more."

    static let unconfirmed = "The reply was lost, so the change may have gone through. "
        + "Try Again checks without adding turns twice."

    static func saying(_ error: EvError) -> String {
        if let reason = error.goalExtendRefusal {
            return words(reason)
        }
        if error.refusesControl {
            return SessionModel.controlRefusal
        }
        return ErrorText(error)?.summary ?? error.message
    }

    /// Plain words for each typed refusal: the reason, not the server's
    /// display text, decides them.
    nonisolated static func words(_ reason: GoalExtendReason?) -> String {
        switch reason {
        case .tokenCeiling: "More turns won't help: the Goal's token budget is spent."
        case .stale: "The Goal changed since this was shown. Review the new limit."
        case .busy: "The session is still busy. Add turns once it is idle."
        case .maxBudget: "The turn limit is already as high as it can go."
        case .unsupportedProvider: "This session's model can't run a Goal."
        case .planMode: "Plan mode is on. Turn it off to add turns."
        case .notTurnLimited: "The Goal isn't stopped by its turn limit."
        case .turnsOutOfRange: "That many turns isn't allowed now. Review the new limit."
        case .operationReused: "This request was already used for another change."
        case .noGoal: "There is no Goal to add turns to."
        case nil: "Adding turns isn't available now."
        }
    }
}
