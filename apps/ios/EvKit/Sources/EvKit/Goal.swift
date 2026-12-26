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
        reason = c.lenient(.reason, "")
        verdict = c.lenient(.verdict, nil)
    }

    enum CodingKeys: String, CodingKey { case id, action, objective, reason, verdict }
}

/// A part of a goal that was finished, as the working model recorded it.
/// A goal with no end in sight ("triage issues until none is left") is
/// followed by these: each says what a batch of the work achieved.
public struct Milestone: Equatable, Sendable, Identifiable {
    /// The record that carries it.
    public var seq: UInt64
    public var text: String
    /// When it was recorded, as the server wrote it.
    public var time: String

    public var id: UInt64 {
        seq
    }

    /// How many a transcript keeps at hand.
    public static let kept = 200
}

/// The plan a session keeps of its own work: steps, each pending, in
/// progress or done. The model writes it whole with its `plan` tool, as
/// often as it likes; the last one stands. They are a goal's milestones:
/// a goal says whether the work is done, and these say how far it is.
public struct Checklist: Equatable, Sendable {
    public struct Step: Equatable, Sendable {
        public enum Status: String, Sendable {
            case pending
            case working = "in_progress"
            case done
        }

        public var text: String
        public var status: Status
    }

    public var title: String
    public var steps: [Step]

    /// From the arguments of a `plan` call; nil when it lists no step.
    public init?(_ arguments: JSONValue) {
        guard case let .array(listed)? = arguments["steps"] else { return nil }
        steps = listed.compactMap { step in
            guard let text = step["text"]?.string, !text.isEmpty else { return nil }
            return Step(text: text, status: Step.Status(rawValue: step["status"]?.string ?? "") ?? .pending)
        }
        guard !steps.isEmpty else { return nil }
        title = arguments["title"]?.string ?? ""
    }

    /// The step being worked on now.
    public var current: Step? {
        steps.first { $0.status == .working }
    }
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
        /// It used its token budget.
        case spent
    }

    /// The owner's id for this goal: the `set` record's id, or the
    /// accepted plan's input id. Empty when the journal gave none.
    public var id = ""
    public var objective: String
    public var status: Status
    /// Why it stands as it does, when something said so.
    public var reason = ""
    /// How many milestones it reached, and what the latest one was.
    public var milestones = 0
    public var milestone = ""

    /// Takes one change. Nil when the change clears the goal; a change
    /// this app does not know leaves the goal as it is.
    public func applying(_ change: GoalChange) -> Goal? {
        var next = self
        switch change.action {
        case "edit":
            next.objective = change.objective.isEmpty ? objective : change.objective
        case "pause": (next.status, next.reason) = (.paused, change.reason)
        case "resume": (next.status, next.reason) = (.working, "")
        case "clear": return nil
        case "complete": (next.status, next.reason) = (.done, change.reason)
        case "block": (next.status, next.reason) = (.blocked, change.reason)
        case "limit": (next.status, next.reason) = (.spent, change.reason)
        case "milestone":
            // progress, not an end: it keeps working.
            next.milestones += 1
            next.milestone = change.reason
        case "audit":
            guard let verdict = change.verdict else { return next }
            switch verdict.verdict {
            case "verified": (next.status, next.reason) = (.done, verdict.reason)
            case "not_done": (next.status, next.reason) = (.working, "")
            default: (next.status, next.reason) = (.paused, verdict.reason)
            }
        default: break
        }
        return next
    }

    /// The goal an accepted plan becomes: its text is the objective.
    public init(plan: String, id: String = "") {
        self.id = id
        objective = plan
        status = .working
    }

    /// The goal a `set` makes.
    public init?(set change: GoalChange) {
        guard change.action == "set", !change.objective.isEmpty else { return nil }
        id = change.id
        objective = change.objective
        status = .working
    }
}

/// The goal shown when a person selected an action.
public struct GoalExpectation: Encodable, Equatable, Sendable {
    private let kind: String
    private let id: String?
    private let objective: String?
    private let finished: Bool?

    public init(_ goal: Goal?) {
        kind = goal == nil ? "absent" : "matching"
        id = goal?.id
        objective = goal?.objective
        finished = goal?.status == .done ? true : nil
    }

    var isAbsent: Bool {
        id == nil
    }

    var hasTarget: Bool {
        guard let id, let objective else { return false }
        return !id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !objective.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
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

/// `file.edit`: someone saved a file of the session through a client.
public struct FileEdit: Decodable, Sendable {
    public var path: String

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = c.lenient(.edit, Edit()).path ?? ""
    }

    private struct Edit: Decodable {
        var path: String?
    }

    enum CodingKeys: String, CodingKey { case edit }
}

/// Plan mode as the journal leaves it, folded the way the server folds it
/// (crates/ev-protocol/src/state.rs): whether it is on, and the revision
/// of the plan the model presented for review, while that still stands.
public struct PlanState: Equatable, Sendable {
    public var enabled = false
    /// The saved revision the model presented; nil when nothing presented
    /// stands. A new message, a save of the draft, a change of the mode
    /// and a turn that did not end well each take it back.
    public var proposal: String?
    /// `present_plan` calls seen while the mode was on, awaiting results.
    var calls: Set<String> = []

    public init() {}

    /// Where the draft is, relative to the session's directory.
    public static func draft(of session: String) -> String {
        ".ev.local/plans/\(session).md"
    }
}

/// `GET /v1/sessions/{id}/file`: a text file of the session.
public struct FileContent: Decodable, Sendable, Equatable {
    public var path: String
    public var content: String
    /// Names this revision; opaque, the server's to compute.
    public var version: String

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = c.lenient(.path, "")
        content = c.lenient(.content, "")
        version = c.lenient(.version, "")
    }

    enum CodingKeys: String, CodingKey { case path, content, version }
}
