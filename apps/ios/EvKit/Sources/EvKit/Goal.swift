import Foundation

/// A change to a session's goal, as the journal records it: an objective
/// the session keeps working toward, turn after turn, until it is done.
public struct GoalChange: Decodable, Sendable {
    public var id: String
    /// `set`, `edit`, `pause`, `resume`, `clear`, a check of the work
    /// (`audit`), or what the working model says of it (`complete`,
    /// `block`).
    public var action: String
    public var objective: String
    /// Turns it may take; zero when the record does not say.
    public var budget: Int
    public var reason: String
    /// What a check of the last turn found, on an `audit`.
    public var verdict: Verdict?

    public struct Verdict: Decodable, Sendable {
        /// `verified`, `not_done` or `uncertain`.
        public var verdict: String
        public var reason: String

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            verdict = c.lenient(.verdict, "")
            reason = c.lenient(.reason, "")
        }

        enum CodingKeys: String, CodingKey { case verdict, reason }
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        action = c.lenient(.action, "")
        objective = c.lenient(.objective, "")
        budget = c.lenient(.budget, 0)
        reason = c.lenient(.reason, "")
        verdict = c.lenient(.verdict, nil)
    }

    enum CodingKeys: String, CodingKey { case id, action, objective, budget, reason, verdict }
}

/// A session's goal as its records leave it, folded the way the server
/// folds them (crates/ev-protocol/src/goal.rs).
public struct Goal: Equatable, Sendable {
    public enum Status: String, Sendable {
        /// The session works toward it, a turn after another.
        case working
        /// Done: checked, or said to be by the model that did the work.
        case done
        /// Stopped until someone resumes it; `reason` says why.
        case paused
        /// The work cannot go on without the person; `reason` says why.
        case blocked
    }

    public var objective: String
    public var status: Status
    /// Turns used, of `budget`.
    public var used = 0
    public var budget = Goal.turns
    /// Why it stands as it does, when something said so.
    public var reason = ""

    /// The turns a goal gets when none are asked for.
    public static let turns = 8

    /// Takes one change. Nil when the change clears the goal; a change
    /// this app does not know leaves the goal as it is.
    public func applying(_ change: GoalChange) -> Goal? {
        var next = self
        switch change.action {
        case "edit":
            next.objective = change.objective.isEmpty ? objective : change.objective
            next.budget = change.budget > 0 ? change.budget : budget
        case "pause": (next.status, next.reason) = (.paused, change.reason)
        case "resume": (next.status, next.reason) = (.working, "")
        case "clear": return nil
        case "complete": (next.status, next.reason) = (.done, change.reason)
        case "block": (next.status, next.reason) = (.blocked, change.reason)
        case "audit":
            guard let verdict = change.verdict else { return next }
            next.used += 1
            switch verdict.verdict {
            case "verified": (next.status, next.reason) = (.done, verdict.reason)
            case "not_done" where next.used >= next.budget:
                (next.status, next.reason) = (.paused, "Used its \(next.budget) turns. \(verdict.reason)")
            case "not_done": next.reason = verdict.reason
            default: (next.status, next.reason) = (.paused, verdict.reason)
            }
        default: break
        }
        return next
    }

    /// The goal a `set` makes.
    public init?(set change: GoalChange) {
        guard change.action == "set", !change.objective.isEmpty else { return nil }
        objective = change.objective
        status = .working
        budget = change.budget > 0 ? change.budget : Goal.turns
    }
}

/// `planning`: Plan mode changed.
public struct Planning: Decodable, Sendable {
    public var enabled: Bool

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        enabled = c.lenient(.enabled, false)
    }

    enum CodingKeys: String, CodingKey { case enabled }
}
