import Foundation

/// One attempt to hand a reviewed plan over for implementation: the input
/// id it goes under, and the revision and text that were read. The server
/// finds an input it already recorded by its id before it admits anything
/// new, so an attempt whose answer was lost is sent again as itself, and
/// can never start the work twice or be refused for having started it.
public struct PlanHandoff: Equatable, Sendable {
    public let id: String
    public let version: String
    public let content: String
    public let expectedIncarnation: String?
    public let requiresIncarnation: Bool
    public private(set) var phase: Phase = .sending
    /// The last authoritative input disposition, when observed.
    public private(set) var disposition: SessionInput.Status?
    /// An attempt ended without the server's word. From then on a refusal
    /// proves nothing: the server checks who asks before it looks for the
    /// input, so a retry can be refused while an earlier send is recorded.
    public private(set) var uncertain = false
    /// Why the server refused the last retry, to show while the attempt
    /// stays unconfirmed.
    public private(set) var refusal: String?

    public enum Phase: Equatable, Sendable {
        /// A request is on its way.
        case sending
        /// A request ended without the server's word: the plan may have
        /// been taken. Only this same input can be sent again.
        case unconfirmed
        /// The server accepted it; it may still be queued.
        case settled
        /// The input was discarded before delivery. A new attempt needs a new ID.
        case discarded
        /// The server answered and refused: nothing was recorded.
        case refused(String)
    }

    /// Neither taken nor refused yet.
    public var isPending: Bool {
        phase == .sending || phase == .unconfirmed
    }

    /// The attempt to send for a plan as read. One that is still pending
    /// goes again as it is, whatever is read now: it is never given a new
    /// id, a newer plan's revision or its text. Otherwise a new one.
    public static func attempt(
        after last: PlanHandoff?, version: String, content: String, expectedIncarnation: String? = nil,
        requiresIncarnation: Bool = false, id: () -> String = EvID.make
    ) -> PlanHandoff {
        if var pending = last, pending.isPending {
            pending.phase = .sending
            pending.refusal = nil
            return pending
        }
        return PlanHandoff(
            id: id(), version: version, content: content, expectedIncarnation: expectedIncarnation,
            requiresIncarnation: requiresIncarnation || expectedIncarnation != nil
        )
    }

    /// Exactly what the server takes, the same for each send of it.
    public var command: Command {
        if let expectedIncarnation {
            return .implementPlanGuarded(
                id: id,
                version: version,
                content: content,
                expectedIncarnation: expectedIncarnation
            )
        }
        return .implementPlan(id: id, version: version, content: content)
    }

    /// The request for input `input` ended, well or with `error`. Only a
    /// pending attempt listens, and only to its own: an answer that comes
    /// after the journal settled it, or for another input, changes nothing.
    public mutating func answered(_ input: String, error: Error? = nil) {
        guard input == id, isPending else { return }
        guard let error else {
            phase = .settled
            return
        }
        // only the server's own refusal of a first send says nothing was
        // recorded. a lost connection or a gateway's error leaves the
        // outcome unknown, and so does any refusal after that: one given
        // before the server looked for this input, a 401 among them,
        // says nothing of the send before.
        guard let refused = error as? EvError, refused.isRefusal else {
            (phase, uncertain) = (.unconfirmed, true)
            return
        }
        if uncertain {
            (phase, refusal) = (.unconfirmed, ErrorText(refused)?.summary ?? refused.message)
        } else {
            phase = .refused(ErrorText(refused)?.summary ?? refused.message)
        }
    }

    /// The journal recorded input `input`. The journal owns acceptance: it
    /// settles the attempt whether the answer was lost, comes later, or
    /// already said otherwise.
    public mutating func recorded(_ input: String) {
        observed(input, status: .queued)
    }

    /// The server's disposition; terminal states cannot regress to queued.
    public mutating func observed(_ input: String, status: SessionInput.Status) {
        guard input == id, disposition == nil || disposition == .queued else { return }
        disposition = status
        phase = status == .discarded ? .discarded : .settled
    }

    /// A queued input was withdrawn before it reached a turn.
    public mutating func discarded(_ input: String) {
        observed(input, status: .discarded)
    }
}
