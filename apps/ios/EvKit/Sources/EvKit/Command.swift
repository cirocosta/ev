import Foundation

/// A body of `POST /v1/sessions/{id}/commands`, mirroring
/// crates/ev-protocol/src/command.rs. The server refuses unknown fields,
/// so each case encodes exactly the fields it sets.
public enum Command: Encodable, Sendable {
    public static let planFeedbackCapability = "plan-feedback-v1"
    public static let goalExtendCapability = "goal-extend-v1"

    case claimControl
    /// `turn` names the running turn a steering input is for; the server
    /// refuses it with `409` once that turn has ended.
    case submit(id: String, text: String, mode: InputMode, attachments: [Attachment] = [], turn: String? = nil)
    case submitPlan(id: String, text: String, mode: InputMode, attachments: [Attachment], turn: String?, lineage: String)
    case discard(input: String)
    /// `takeControl` takes control only if `turn` still runs, with the
    /// interrupt, under one lock (`interrupt-take-control-v1`).
    case interrupt(turn: String?, takeControl: Bool = false)
    /// `takeControl`, on a server with `decision-take-control-v1`, takes
    /// control only if the server accepts this decision, under one lock.
    case decide(approval: String, approved: Bool, reason: String? = nil, takeControl: Bool = false)
    case answer(question: String, answers: [Reply], reason: String? = nil, takeControl: Bool = false)
    case changeSettings(provider: String? = nil, model: String? = nil, effort: String? = nil)
    case setPlanning(Bool)
    /// Sets the objective the session works toward until it is done.
    case setGoal(id: String, objective: String)
    case pauseGoal
    case resumeGoal
    case extendGoal(goalID: String, revision: UInt64, additionalTurns: UInt32, operationID: String)
    case clearGoal
    /// Accepts the plan as presented and starts its implementation as a
    /// goal: the exact revision and text that were reviewed.
    case implementPlan(id: String, version: String, content: String)
    /// Queues feedback only if the same saved proposal still stands.
    case revisePlan(id: String, revision: String, text: String)
    /// Sets the session's title; empty resets it to the automatic one.
    /// `revision` is the title revision this client last saw, which the
    /// server checks so one rename does not overwrite another. `request`
    /// makes a repeat answer the recorded change.
    case changeTitle(String, revision: UInt64, request: String)

    public enum InputMode: String, Encodable, Sendable {
        /// Reaches the model at its next step during a running turn.
        case steer
        /// Waits until the running turn ends.
        case queue
    }

    private enum Keys: String, CodingKey {
        case type, id, text, mode, attachments, input, expect, turn, lineage
        case approval, approved, reason, question, answers
        case provider, model, effort, enabled, objective, implementation, version, content, goal
        case title, revision
        case goalID = "goal_id"
        case additionalTurns = "additional_turns"
        case operationID = "operation_id"
        case request = "request_id"
        case planRevision = "plan_revision"
        case takeControl = "take_control"
    }

    private struct SentAttachment: Encodable {
        var ref: String
        var name: String
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .claimControl:
            try c.encode("control.claim", forKey: .type)
        case let .submit(id, text, mode, attachments, turn):
            try c.encode("input.submit", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode(text, forKey: .text)
            try c.encode(mode, forKey: .mode)
            try c.encodeUnlessEmpty(mode == .steer ? turn : nil, forKey: .turn)
            // the server fills in every field but the name.
            try c.encodeUnlessEmpty(
                attachments.map { SentAttachment(ref: $0.ref, name: $0.name) },
                forKey: .attachments
            )
        case let .submitPlan(id, text, mode, attachments, turn, lineage):
            try c.encode("input.submit_plan", forKey: .type)
            try c.encode(lineage, forKey: .lineage)
            var input = c.nestedContainer(keyedBy: Keys.self, forKey: .input)
            try input.encode(id, forKey: .id)
            try input.encode(text, forKey: .text)
            try input.encode(mode, forKey: .mode)
            try input.encodeUnlessEmpty(mode == .steer ? turn : nil, forKey: .turn)
            try input.encodeUnlessEmpty(attachments.map { SentAttachment(ref: $0.ref, name: $0.name) }, forKey: .attachments)
        case let .discard(input):
            try c.encode("input.discard", forKey: .type)
            try c.encode(input, forKey: .input)
        case let .interrupt(turn, takeControl):
            try c.encode("turn.interrupt", forKey: .type)
            if let turn, !turn.isEmpty {
                try c.encode(["turn": turn], forKey: .expect)
            }
            try c.encodeIfTrue(takeControl, forKey: .takeControl)
        case let .decide(approval, approved, reason, takeControl):
            try c.encode("approval.decide", forKey: .type)
            try c.encode(approval, forKey: .approval)
            try c.encode(approved, forKey: .approved)
            try c.encodeUnlessEmpty(reason, forKey: .reason)
            try c.encodeIfTrue(takeControl, forKey: .takeControl)
        case let .answer(question, answers, reason, takeControl):
            try c.encode("question.answer", forKey: .type)
            try c.encode(question, forKey: .question)
            try c.encodeUnlessEmpty(answers, forKey: .answers)
            try c.encodeUnlessEmpty(reason, forKey: .reason)
            try c.encodeIfTrue(takeControl, forKey: .takeControl)
        case let .changeSettings(provider, model, effort):
            try c.encode("settings.change", forKey: .type)
            try c.encodeIfPresent(provider, forKey: .provider)
            try c.encodeIfPresent(model, forKey: .model)
            try c.encodeIfPresent(effort, forKey: .effort)
        case let .setPlanning(enabled):
            try c.encode("planning.set", forKey: .type)
            try c.encode(enabled, forKey: .enabled)
        case .setGoal, .pauseGoal, .resumeGoal, .extendGoal, .clearGoal, .implementPlan, .revisePlan, .changeTitle:
            try encodeWork(into: &c)
        }
    }
}

extension Command {
    /// The ways of working beyond a message: a goal, and a plan accepted.
    private func encodeWork(into c: inout KeyedEncodingContainer<Keys>) throws {
        switch self {
        case let .setGoal(id, objective):
            try c.encode("goal.set", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode(objective, forKey: .objective)
        // these three refuse any field.
        case .pauseGoal: try c.encode("goal.pause", forKey: .type)
        case .resumeGoal: try c.encode("goal.resume", forKey: .type)
        case .clearGoal: try c.encode("goal.clear", forKey: .type)
        case let .extendGoal(goalID, revision, additionalTurns, operationID):
            try c.encode("goal.extend", forKey: .type)
            try c.encode(goalID, forKey: .goalID)
            try c.encode(revision, forKey: .revision)
            try c.encode(additionalTurns, forKey: .additionalTurns)
            try c.encode(operationID, forKey: .operationID)
        case let .implementPlan(id, version, content):
            // the server takes exactly this: a steer with fixed words.
            try c.encode("input.submit", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode("steer", forKey: .mode)
            try c.encode("Implement the saved plan.", forKey: .text)
            var plan = c.nestedContainer(keyedBy: Keys.self, forKey: .implementation)
            try plan.encode(version, forKey: .version)
            try plan.encode(content, forKey: .content)
            try plan.encode(true, forKey: .goal)
        case let .revisePlan(id, revision, text):
            try c.encode("input.submit", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode("queue", forKey: .mode)
            try c.encode(text, forKey: .text)
            try c.encode(revision, forKey: .planRevision)
        case let .changeTitle(title, revision, request):
            try c.encode("meta.change", forKey: .type)
            // an empty title is sent: it is how the title is reset.
            try c.encode(title, forKey: .title)
            try c.encode(request, forKey: .request)
            // the server that takes `request_id` takes this too: both came
            // in one change. 0 is said, not left out: it is never edited.
            try c.encode(["title_revision": revision], forKey: .expect)
        default: break
        }
    }
}

/// Client-chosen ids: 32 lowercase hexadecimal characters.
public enum EvID {
    public static func make() -> String {
        var g = SystemRandomNumberGenerator()
        let bytes = (0 ..< 16).map { _ in UInt8.random(in: 0 ... 255, using: &g) }
        return bytes.withUnsafeBytes(Hex.encode)
    }
}

extension KeyedEncodingContainer {
    /// The server reads an absent field as empty and refuses some empty
    /// ones, so empty values stay off the wire.
    mutating func encodeUnlessEmpty(_ value: String?, forKey key: Key) throws {
        if let value, !value.isEmpty {
            try encode(value, forKey: key)
        }
    }

    mutating func encodeUnlessEmpty(_ value: [some Encodable], forKey key: Key) throws {
        if !value.isEmpty {
            try encode(value, forKey: key)
        }
    }
}

extension Command {
    /// This command sent so it takes control only if the server accepts
    /// it, and the capability that says the server can: a stop of a named
    /// turn, an approval decision, an answer. Nil for any other command,
    /// and for one already sent that way.
    var takingControl: (command: Command, capability: String)? {
        switch self {
        case let .interrupt(turn?, false) where !turn.isEmpty:
            (.interrupt(turn: turn, takeControl: true), EvClient.interruptTakesControl)
        case let .decide(approval, approved, reason, false):
            (
                .decide(approval: approval, approved: approved, reason: reason, takeControl: true),
                EvClient.decisionTakesControl
            )
        case let .answer(question, answers, reason, false):
            (
                .answer(question: question, answers: answers, reason: reason, takeControl: true),
                EvClient.decisionTakesControl
            )
        default: nil
        }
    }

    /// An approval decision or an answer: never followed by a claim.
    var isDecision: Bool {
        switch self {
        case .decide, .answer: true
        default: false
        }
    }

    var isGoalExtension: Bool {
        if case .extendGoal = self { return true }
        return false
    }

    /// Already sent to take control with itself: never followed by a claim.
    var takesControl: Bool {
        switch self {
        case let .interrupt(_, takeControl): takeControl
        case let .decide(_, _, _, takeControl): takeControl
        case let .answer(_, _, _, takeControl): takeControl
        default: false
        }
    }
}

extension KeyedEncodingContainer {
    /// A flag the server reads as false when absent: sent only when true.
    mutating func encodeIfTrue(_ value: Bool, forKey key: Key) throws {
        if value {
            try encode(true, forKey: key)
        }
    }
}
