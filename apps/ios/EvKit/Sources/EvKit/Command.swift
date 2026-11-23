import Foundation

/// A body of `POST /v1/sessions/{id}/commands`, mirroring
/// crates/ev-protocol/src/command.rs. The server refuses unknown fields,
/// so each case encodes exactly the fields it sets.
public enum Command: Encodable, Sendable {
    case claimControl
    /// `turn` names the running turn a steering input is for; the server
    /// refuses it with `409` once that turn has ended.
    case submit(id: String, text: String, mode: InputMode, attachments: [Attachment] = [], turn: String? = nil)
    case discard(input: String)
    case interrupt(turn: String?)
    case decide(approval: String, approved: Bool, reason: String? = nil)
    case answer(question: String, answers: [Reply], reason: String? = nil)
    case changeSettings(provider: String? = nil, model: String? = nil, effort: String? = nil)
    case setPlanning(Bool)
    case setGoal(id: String, objective: String, budget: UInt32? = nil, tokenBudget: UInt64? = nil)
    case editGoal(objective: String? = nil, budget: UInt32? = nil, tokenBudget: UInt64? = nil)
    case pauseGoal
    case resumeGoal
    case clearGoal

    public enum InputMode: String, Encodable, Sendable {
        /// Reaches the model at its next step during a running turn.
        case steer
        /// Waits until the running turn ends.
        case queue
    }

    private enum Keys: String, CodingKey {
        case type, id, text, mode, attachments, input, expect, turn
        case approval, approved, reason, question, answers
        case provider, model, effort, enabled, objective, budget
        case tokenBudget = "token_budget"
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
        case let .discard(input):
            try c.encode("input.discard", forKey: .type)
            try c.encode(input, forKey: .input)
        case let .interrupt(turn):
            try c.encode("turn.interrupt", forKey: .type)
            if let turn, !turn.isEmpty {
                try c.encode(["turn": turn], forKey: .expect)
            }
        case let .decide(approval, approved, reason):
            try c.encode("approval.decide", forKey: .type)
            try c.encode(approval, forKey: .approval)
            try c.encode(approved, forKey: .approved)
            try c.encodeUnlessEmpty(reason, forKey: .reason)
        case let .answer(question, answers, reason):
            try c.encode("question.answer", forKey: .type)
            try c.encode(question, forKey: .question)
            try c.encodeUnlessEmpty(answers, forKey: .answers)
            try c.encodeUnlessEmpty(reason, forKey: .reason)
        case let .changeSettings(provider, model, effort):
            try c.encode("settings.change", forKey: .type)
            try c.encodeIfPresent(provider, forKey: .provider)
            try c.encodeIfPresent(model, forKey: .model)
            try c.encodeIfPresent(effort, forKey: .effort)
        case let .setPlanning(enabled):
            try c.encode("planning.set", forKey: .type)
            try c.encode(enabled, forKey: .enabled)
        case let .setGoal(id, objective, budget, tokenBudget):
            try c.encode("goal.set", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode(objective, forKey: .objective)
            try c.encodeIfPresent(budget, forKey: .budget)
            try c.encodeIfPresent(tokenBudget, forKey: .tokenBudget)
        case let .editGoal(objective, budget, tokenBudget):
            try c.encode("goal.edit", forKey: .type)
            try c.encodeIfPresent(objective, forKey: .objective)
            try c.encodeIfPresent(budget, forKey: .budget)
            try c.encodeIfPresent(tokenBudget, forKey: .tokenBudget)
        case .pauseGoal:
            try c.encode("goal.pause", forKey: .type)
        case .resumeGoal:
            try c.encode("goal.resume", forKey: .type)
        case .clearGoal:
            try c.encode("goal.clear", forKey: .type)
        }
    }
}

/// Client-chosen ids: 32 lowercase hexadecimal characters.
public enum EvID {
    public static func make() -> String {
        var g = SystemRandomNumberGenerator()
        return (0 ..< 16).map { _ in String(format: "%02x", UInt8.random(in: 0 ... 255, using: &g)) }.joined()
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
