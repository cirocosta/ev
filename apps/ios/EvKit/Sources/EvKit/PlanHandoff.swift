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
    public private(set) var phase: Phase = .sending

    public enum Phase: Equatable, Sendable {
        /// A request is on its way.
        case sending
        /// A request ended without the server's word: the plan may have
        /// been taken. Only this same input can be sent again.
        case unconfirmed
        /// The server took it, by its receipt or by the journal's record.
        case settled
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
        after last: PlanHandoff?, version: String, content: String, id: () -> String = EvID.make
    ) -> PlanHandoff {
        if var pending = last, pending.isPending {
            pending.phase = .sending
            return pending
        }
        return PlanHandoff(id: id(), version: version, content: content)
    }

    /// Exactly what the server takes, the same for each send of it.
    public var command: Command {
        .implementPlan(id: id, version: version, content: content)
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
        // only the server's own refusal says nothing was recorded: it
        // looks for this input before it admits it anew. a lost
        // connection or a gateway's error leaves the outcome unknown.
        if let refusal = error as? EvError, refusal.isRefusal {
            phase = .refused(refusal.localizedDescription)
        } else {
            phase = .unconfirmed
        }
    }

    /// The journal recorded input `input`. The journal owns acceptance: it
    /// settles the attempt whether the answer was lost, comes later, or
    /// already said otherwise.
    public mutating func recorded(_ input: String) {
        if input == id {
            phase = .settled
        }
    }
}
