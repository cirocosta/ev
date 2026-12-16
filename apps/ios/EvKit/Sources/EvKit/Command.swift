import Foundation

/// A body of `POST /v1/sessions/{id}/commands`, mirroring
/// crates/ev-protocol/src/command.rs. The server refuses unknown fields,
/// so each case encodes exactly the fields it sets.
public enum Command: Encodable, Sendable {
    case claimControl
    case claimControlGuarded(expectedIncarnation: String)
    /// `turn` names the running turn a steering input is for; the server
    /// refuses it with `409` once that turn has ended.
    case submit(id: String, text: String, mode: InputMode, attachments: [Attachment] = [], turn: String? = nil)
    case submitPlan(
        id: String,
        text: String,
        mode: InputMode,
        attachments: [Attachment],
        turn: String?,
        lineage: String
    )
    /// Use only with a server advertising `session-inputs-v3`.
    case submitGuarded(
        id: String,
        text: String,
        mode: InputMode,
        attachments: [Attachment] = [],
        turn: String? = nil,
        expectedIncarnation: String,
        takeControl: Bool = false
    )
    /// For a staged queue, pass the selected mode, including a pending switch.
    /// Omitting it requires Plan mode to be active at admission.
    case submitPlanGuarded(
        id: String, text: String, mode: InputMode, attachments: [Attachment], turn: String?,
        lineage: String, expectedIncarnation: String, expectedPlanning: Bool? = nil, takeControl: Bool = false
    )
    case discard(input: String)
    /// `takeControl` takes control only if `turn` still runs, with the
    /// interrupt, under one lock.
    case interrupt(turn: String?, takeControl: Bool = false, expectedIncarnation: String? = nil)
    /// `takeControl` takes control only if the server accepts this
    /// decision, under one lock.
    case decide(approval: String, approved: Bool, reason: String? = nil, takeControl: Bool = false)
    case answer(question: String, answers: [Reply], reason: String? = nil, takeControl: Bool = false)
    case changeSettings(
        provider: String? = nil,
        model: String? = nil,
        effort: String? = nil,
        expectedIncarnation: String? = nil
    )
    case setPlanning(Bool, expectedIncarnation: String? = nil)
    /// Sets the objective the session works toward until it is done.
    case setGoal(
        id: String, objective: String, expectedIncarnation: String? = nil,
        expect: GoalExpectation? = nil, takeControl: Bool = false
    )
    case pauseGoal
    case resumeGoal
    case clearGoal
    /// Acts on a goal only in the selected session incarnation.
    case goalActionGuarded(
        GoalAction, expectedIncarnation: String, expect: GoalExpectation? = nil, takeControl: Bool = false
    )
    /// Accepts the plan as presented and starts its implementation as a
    /// goal: the exact revision and text that were reviewed.
    case implementPlan(id: String, version: String, content: String)
    case implementPlanGuarded(id: String, version: String, content: String, expectedIncarnation: String)
    /// Queues feedback only if the same saved proposal still stands.
    case revisePlan(id: String, revision: String, text: String)
    case revisePlanGuarded(id: String, revision: String, text: String, expectedIncarnation: String)
    /// Sets the session's title; empty resets it to the automatic one.
    /// `revision` is the title revision this client last saw, which the
    /// server checks so one rename does not overwrite another. `request`
    /// makes a repeat answer the recorded change.
    case changeTitle(String, revision: UInt64, request: String)

    public enum GoalAction: String, Sendable {
        case pause, resume, clear
    }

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
        case request = "request_id"
        case planRevision = "plan_revision"
        case takeControl = "take_control"
        case expectedIncarnation = "expected_incarnation"
        case expectedPlanning = "expected_planning"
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
        case let .claimControlGuarded(incarnation):
            try c.encode("control.claim", forKey: .type)
            try c.encode(incarnation, forKey: .expectedIncarnation)
        case .submit, .submitPlan, .submitGuarded, .submitPlanGuarded:
            try encodeSubmission(into: &c)
        case let .discard(input):
            try c.encode("input.discard", forKey: .type)
            try c.encode(input, forKey: .input)
        case .interrupt, .decide, .answer:
            try encodeResponse(into: &c)
        case .changeSettings, .setPlanning:
            try encodeSettings(into: &c)
        case .setGoal, .pauseGoal, .resumeGoal, .clearGoal, .goalActionGuarded,
             .implementPlan, .implementPlanGuarded, .revisePlan, .revisePlanGuarded, .changeTitle:
            try encodeWork(into: &c)
        }
    }

    private func encodeSubmission(into c: inout KeyedEncodingContainer<Keys>) throws {
        switch self {
        case let .submit(id, text, mode, attachments, turn):
            try c.encode("input.submit", forKey: .type)
            try Self.encodeInput(
                &c,
                .init(id: id, text: text, mode: mode, attachments: attachments, turn: turn, incarnation: nil)
            )
        case let .submitPlan(id, text, mode, attachments, turn, lineage):
            try c.encode("input.submit_plan", forKey: .type)
            try c.encode(lineage, forKey: .lineage)
            var input = c.nestedContainer(keyedBy: Keys.self, forKey: .input)
            try Self.encodeInput(
                &input,
                .init(id: id, text: text, mode: mode, attachments: attachments, turn: turn, incarnation: nil)
            )
        case let .submitGuarded(id, text, mode, attachments, turn, incarnation, takeControl):
            try c.encode("input.submit", forKey: .type)
            try Self.encodeInput(
                &c,
                .init(
                    id: id,
                    text: text,
                    mode: mode,
                    attachments: attachments,
                    turn: turn,
                    incarnation: incarnation,
                    takeControl: takeControl
                )
            )
        case let .submitPlanGuarded(id, text, mode, attachments, turn, lineage, incarnation, planning, takeControl):
            try c.encode("input.submit_plan", forKey: .type)
            try c.encode(lineage, forKey: .lineage)
            try c.encodeIfPresent(planning, forKey: .expectedPlanning)
            var input = c.nestedContainer(keyedBy: Keys.self, forKey: .input)
            try Self.encodeInput(
                &input,
                .init(
                    id: id,
                    text: text,
                    mode: mode,
                    attachments: attachments,
                    turn: turn,
                    incarnation: incarnation,
                    takeControl: takeControl
                )
            )
        default: break
        }
    }

    private func encodeSettings(into c: inout KeyedEncodingContainer<Keys>) throws {
        switch self {
        case let .changeSettings(provider, model, effort, incarnation):
            try c.encode("settings.change", forKey: .type)
            try c.encodeIfPresent(provider, forKey: .provider)
            try c.encodeIfPresent(model, forKey: .model)
            try c.encodeIfPresent(effort, forKey: .effort)
            try c.encodeIfPresent(incarnation, forKey: .expectedIncarnation)
        case let .setPlanning(enabled, incarnation):
            try c.encode("planning.set", forKey: .type)
            try c.encode(enabled, forKey: .enabled)
            try c.encodeIfPresent(incarnation, forKey: .expectedIncarnation)
        default: break
        }
    }

    private func encodeResponse(into c: inout KeyedEncodingContainer<Keys>) throws {
        switch self {
        case let .interrupt(turn, takeControl, incarnation):
            try c.encode("turn.interrupt", forKey: .type)
            if let turn, !turn.isEmpty {
                try c.encode(["turn": turn], forKey: .expect)
            }
            try c.encodeIfTrue(takeControl, forKey: .takeControl)
            try c.encodeIfPresent(incarnation, forKey: .expectedIncarnation)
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
        default: break
        }
    }

    private struct InputFields {
        var id: String
        var text: String
        var mode: InputMode
        var attachments: [Attachment]
        var turn: String?
        var incarnation: String?
        var takeControl = false
    }

    private static func encodeInput(_ c: inout KeyedEncodingContainer<Keys>, _ input: InputFields) throws {
        try c.encode(input.id, forKey: .id)
        try c.encode(input.text, forKey: .text)
        try c.encode(input.mode, forKey: .mode)
        try c.encodeUnlessEmpty(input.mode == .steer ? input.turn : nil, forKey: .turn)
        try c.encodeUnlessEmpty(
            input.attachments.map { SentAttachment(ref: $0.ref, name: $0.name) },
            forKey: .attachments
        )
        try c.encodeIfPresent(input.incarnation, forKey: .expectedIncarnation)
        try c.encodeIfTrue(input.takeControl, forKey: .takeControl)
    }
}

extension Command {
    /// The ways of working beyond a message: a goal, and a plan accepted.
    private func encodeWork(into c: inout KeyedEncodingContainer<Keys>) throws {
        switch self {
        case let .setGoal(id, objective, incarnation, expect, takeControl):
            try c.encode("goal.set", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode(objective, forKey: .objective)
            try c.encodeIfPresent(incarnation, forKey: .expectedIncarnation)
            try c.encodeIfPresent(expect, forKey: .expect)
            try c.encodeIfTrue(takeControl, forKey: .takeControl)
        case .pauseGoal: try c.encode("goal.pause", forKey: .type)
        case .resumeGoal: try c.encode("goal.resume", forKey: .type)
        case .clearGoal: try c.encode("goal.clear", forKey: .type)
        case let .goalActionGuarded(action, incarnation, expect, takeControl):
            try c.encode("goal.\(action.rawValue)", forKey: .type)
            try c.encode(incarnation, forKey: .expectedIncarnation)
            try c.encodeIfPresent(expect, forKey: .expect)
            try c.encodeIfTrue(takeControl, forKey: .takeControl)
        case let .implementPlan(id, version, content):
            try Self.encodeImplementation(&c, id, version, content, nil)
        case let .implementPlanGuarded(id, version, content, incarnation):
            try Self.encodeImplementation(&c, id, version, content, incarnation)
        case let .revisePlan(id, revision, text):
            try c.encode("input.submit", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode("queue", forKey: .mode)
            try c.encode(text, forKey: .text)
            try c.encode(revision, forKey: .planRevision)
        case let .revisePlanGuarded(id, revision, text, incarnation):
            try c.encode("input.submit", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode("queue", forKey: .mode)
            try c.encode(text, forKey: .text)
            try c.encode(revision, forKey: .planRevision)
            try c.encode(incarnation, forKey: .expectedIncarnation)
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

    private static func encodeImplementation(
        _ c: inout KeyedEncodingContainer<Keys>, _ id: String, _ version: String, _ content: String,
        _ incarnation: String?
    ) throws {
        try c.encode("input.submit", forKey: .type)
        try encodeInput(
            &c,
            .init(
                id: id,
                text: "Implement the saved plan.",
                mode: .steer,
                attachments: [],
                turn: nil,
                incarnation: incarnation
            )
        )
        var plan = c.nestedContainer(keyedBy: Keys.self, forKey: .implementation)
        try plan.encode(version, forKey: .version)
        try plan.encode(content, forKey: .content)
        try plan.encode(true, forKey: .goal)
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
    /// This command takes control only if the server accepts it. The caller
    /// must revalidate guarded inputs before sending the returned command.
    public var takingControl: Command? {
        let nonblank: (String) -> Bool = { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        func valid(_ mode: InputMode, _ turn: String?, _ life: String) -> Bool {
            nonblank(life) && (mode == .queue || (turn.map(nonblank) ?? false))
        }
        return switch self {
        case let .submitGuarded(id, text, mode, attachments, turn, life, false) where valid(mode, turn, life):
            .submitGuarded(
                id: id,
                text: text,
                mode: mode,
                attachments: attachments,
                turn: turn,
                expectedIncarnation: life,
                takeControl: true
            )
        case let .submitPlanGuarded(id, text, mode, attachments, turn, lineage, life, planning, false)
            where valid(mode, turn, life):
            .submitPlanGuarded(
                id: id,
                text: text,
                mode: mode,
                attachments: attachments,
                turn: turn,
                lineage: lineage,
                expectedIncarnation: life,
                expectedPlanning: planning,
                takeControl: true
            )
        case let .setGoal(id, objective, life?, expect?, false)
            where nonblank(id) && nonblank(objective) && nonblank(life) && (expect.isAbsent || expect.hasTarget):
            .setGoal(id: id, objective: objective, expectedIncarnation: life, expect: expect, takeControl: true)
        case let .goalActionGuarded(action, life, expect?, false) where nonblank(life) && expect.hasTarget:
            .goalActionGuarded(action, expectedIncarnation: life, expect: expect, takeControl: true)
        case let .interrupt(turn?, false, incarnation) where !turn.isEmpty:
            .interrupt(turn: turn, takeControl: true, expectedIncarnation: incarnation)
        case let .decide(approval, approved, reason, false):
            .decide(approval: approval, approved: approved, reason: reason, takeControl: true)
        case let .answer(question, answers, reason, false):
            .answer(question: question, answers: answers, reason: reason, takeControl: true)
        default: nil
        }
    }

    var claimIncarnation: String? {
        switch self {
        case let .goalActionGuarded(_, incarnation, _, _): incarnation
        case let .changeSettings(_, _, _, incarnation), let .setPlanning(_, incarnation),
             let .setGoal(_, _, incarnation, _, _): incarnation
        default: nil
        }
    }

    /// A witnessed goal must never be preceded by an independent claim.
    var hasGoalExpectation: Bool {
        switch self {
        case let .setGoal(_, _, _, expect, _), let .goalActionGuarded(_, _, expect, _): expect != nil
        default: false
        }
    }

    /// Already sent to take control with itself: never followed by a claim.
    var takesControl: Bool {
        switch self {
        case .claimControlGuarded: true
        case let .setGoal(_, _, _, _, takeControl), let .goalActionGuarded(_, _, _, takeControl): takeControl
        case let .interrupt(_, takeControl, _): takeControl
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

extension Command {
    struct InputDetails {
        let id: String
        let nonblank: Bool
        let guarded: Bool
        var lineage: String?
    }

    var inputDetails: InputDetails? {
        func nonblank(_ text: String, _ attachments: [Attachment] = []) -> Bool {
            !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty
        }
        return switch self {
        case let .submit(id, text, _, attachments, _):
            InputDetails(id: id, nonblank: nonblank(text, attachments), guarded: false)
        case let .submitGuarded(id, text, _, attachments, _, _, _):
            InputDetails(id: id, nonblank: nonblank(text, attachments), guarded: true)
        case let .submitPlan(id, text, _, attachments, _, lineage):
            InputDetails(id: id, nonblank: nonblank(text, attachments), guarded: false, lineage: lineage)
        case let .submitPlanGuarded(id, text, _, attachments, _, lineage, _, _, _):
            InputDetails(id: id, nonblank: nonblank(text, attachments), guarded: true, lineage: lineage)
        case let .revisePlan(id, _, text):
            InputDetails(id: id, nonblank: nonblank(text), guarded: false)
        case let .revisePlanGuarded(id, _, text, _):
            InputDetails(id: id, nonblank: nonblank(text), guarded: true)
        case let .implementPlan(id, _, _):
            InputDetails(id: id, nonblank: true, guarded: false)
        case let .implementPlanGuarded(id, _, _, _):
            InputDetails(id: id, nonblank: true, guarded: true)
        default: nil
        }
    }
}
