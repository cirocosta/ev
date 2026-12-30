import EvKit
import Foundation

/// All copies of a Daemon share the socket client ID and its claims.
actor Control {
    private(set) var held: Set<Target> = []

    func update(_ target: Target, held: Bool) {
        if held {
            self.held.insert(target)
        } else {
            self.held.remove(target)
        }
    }
}

/// A draft becomes a specific input when the person presses Send.
/// Selection changes, lost responses and retries must preserve that identity.
package struct Submission: Identifiable, Codable, Equatable, Sendable {
    package let id: String
    package let target: Target
    package let lineage: String
    package let planning: Bool
    package let text: String
    package let attachments: [Attachment]
    /// Freeze the actual wire text. The extra metadata only restores
    /// removable chips if this message needs attention after a relaunch.
    let references: [FileReference]?
    package static let filePrefix = "File: "

    static func compose(_ text: String, _ references: [FileReference]) -> String {
        guard !references.isEmpty else { return text }
        let suffix = references.map { filePrefix + $0.location }.joined(separator: "\n")
        return text.isEmpty ? suffix : text + "\n\n" + suffix
    }

    var draftText: String? {
        guard let references else { return text }
        guard !references.isEmpty,
              references.allSatisfy({ FileReference.valid($0.path) && ($0.lines?.lowerBound ?? 1) > 0 })
        else { return nil }
        // Older drafts froze bare paths. Never rewrite their wire text on retry.
        return removingSuffix(Self.compose("", references))
            ?? removingSuffix(references.map(\.location).joined(separator: "\n"))
    }

    private func removingSuffix(_ ending: String) -> String? {
        if text.utf8.elementsEqual(ending.utf8) {
            return ""
        }
        let bytes = ("\n\n" + ending).utf8
        guard text.utf8.suffix(bytes.count).elementsEqual(bytes) else { return nil }
        return String(bytes: text.utf8.dropLast(bytes.count), encoding: .utf8)
    }

    package init(
        _ view: Conversation, text: String, attachments: [Attachment] = [], references: [FileReference] = [],
    ) throws {
        guard !view.closed, !view.lineage.isEmpty else {
            throw DaemonError.invalid("Wait for a live chapter.")
        }
        guard view.question == nil else {
            throw DaemonError.invalid("Answer or decline the question before sending a message.")
        }
        let message = Self.compose(text, references)
        guard !message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty else {
            throw DaemonError.invalid("Write a message or add an image.")
        }
        guard message.utf8.count <= 1 << 20 else {
            throw DaemonError.invalid("Keep the message under 1 MiB.")
        }
        id = newID()
        target = view.target
        lineage = view.lineage
        planning = view.planning
        self.text = message
        self.attachments = attachments
        self.references = references.isEmpty ? nil : references
    }

    func body(takeControl: Bool) throws -> Data {
        let command = Command.submitPlanGuarded(
            id: id, text: text, mode: .queue, attachments: attachments, turn: nil,
            lineage: lineage, expectedIncarnation: target.incarnation,
            expectedPlanning: planning, takeControl: takeControl,
        )
        return try JSONEncoder().encode(command)
    }
}

package enum Delivery: Equatable, Sendable {
    case accepted
    case needsControl
    case refused(String)
    case uncertain

    init(_ error: any Error, takingControl: Bool = false) {
        switch error {
        case DaemonError.refused(409, "not_controller", _, _) where !takingControl:
            self = .needsControl
        case let DaemonError.refused(status, _, _, message) where (400 ..< 500).contains(status) && status != 408:
            self = .refused(message)
        default:
            // The owner may have synced this input before the connection broke.
            self = .uncertain
        }
    }
}

package extension Daemon {
    func submit(_ input: Submission, takeControl: Bool = false) async -> Delivery {
        let body: Data
        do {
            body = try input.body(takeControl: takeControl)
            try await verify(input.target.domain)
            try Task.checkCancellation()
        } catch {
            return .refused(error.localizedDescription)
        }
        do {
            let receipt: EvClient.CommandReceipt = try await read(
                input.target.path + "/commands", method: "POST", body: body,
            )
            guard let durable = receipt.input, let high = receipt.seq,
                  durable.id == input.id, durable.seq > 0, durable.seq <= high, receipt.lineage == input.lineage
            else { return .uncertain }
            if takeControl {
                await control.update(input.target, held: true)
            }
            return .accepted
        } catch {
            return Delivery(error, takingControl: takeControl)
        }
    }

    /// Look up the original ID without issuing any commands. A restart can
    /// change the lineage while retaining the input in the same incarnation.
    func status(of input: Submission) async throws -> SessionInput.Status {
        try await verify(input.target.domain)
        let row: SessionInput = try await read(input.target.path + "/inputs/" + input.id)
        guard row.id == input.id, row.seq > 0, !row.lineage.isEmpty, row.incarnation == input.target.incarnation,
              row.status == .queued ? row.resolvedSeq == nil : (row.resolvedSeq ?? 0) > row.seq
        else { throw DaemonError.invalid("The server did not confirm this message.") }
        return row.status
    }

    func stop(_ view: Conversation, takeControl: Bool = false) async throws {
        guard !view.closed, let turn = view.turn, !turn.isEmpty else {
            throw DaemonError.invalid("There is no running turn to stop.")
        }
        try await send(
            Command.interrupt(turn: turn, takeControl: takeControl, expectedIncarnation: view.target.incarnation),
            to: view.target,
        )
        if takeControl {
            await control.update(view.target, held: true)
        }
    }

    /// The question guard binds the answer to both turn and incarnation.
    /// The server forbids combining this guard with a control transfer.
    func answer(_ view: Conversation, replies: [Reply]?) async throws {
        guard !view.closed, let turn = view.turn, !turn.isEmpty, let question = view.question,
              !question.id.isEmpty, !question.questions.isEmpty,
              replies == nil || replies?.count == question.questions.count
        else { throw DaemonError.invalid("Check the pending question.") }
        struct Answer: Encodable {
            let type = "question.answer"
            let question: String
            let answers: [Reply]?
            let reason: String?
            let `guard`: [String: String]
        }
        let answer = Answer(
            question: question.id, answers: replies, reason: replies == nil ? "The user declined to answer." : nil,
            guard: ["expected_incarnation": view.target.incarnation, "turn": turn],
        )
        try await send(answer, to: view.target)
    }

    /// A claim is a separate user action. Never retry a refused answer here.
    func claim(_ target: Target) async throws {
        try await send(Command.claimControlGuarded(expectedIncarnation: target.incarnation), to: target)
        await control.update(target, held: true)
    }

    func release(_ target: Target) async throws {
        try await send(["type": "control.release", "expected_incarnation": target.incarnation], to: target)
        await control.update(target, held: false)
    }

    /// A release is guarded by the incarnation. The owner ignores it if
    /// someone else has taken control in the meantime.
    func releaseControls() async {
        let held = await control.held
        await withTaskGroup(of: Void.self) { group in
            for target in held {
                group.addTask { try? await release(target) }
            }
        }
    }

    /// A model name belongs to a connection. Send them together even when
    /// only the name changes. An effort pick leaves both fields alone.
    internal func configure(_ target: Target, from old: ModelSelection, to new: ModelSelection) async throws -> UInt64 {
        guard !new.choice.provider.isEmpty, !new.choice.model.isEmpty else {
            throw DaemonError.invalid("Choose a model and provider first.")
        }
        let choice = old.choice == new.choice ? nil : new.choice
        let effort = old.effort == new.effort ? nil : new.effort
        let command = Command.changeSettings(
            provider: choice?.provider, model: choice?.model, effort: effort, expectedIncarnation: target.incarnation,
        )
        return try await send(command, to: target)
    }

    @discardableResult
    private func send(_ command: some Encodable & Sendable, to target: Target) async throws -> UInt64 {
        let body = try JSONEncoder().encode(command)
        try await verify(target.domain)
        try Task.checkCancellation()
        let result: EvClient.CommandReceipt = try await read(target.path + "/commands", method: "POST", body: body)
        guard let seq = result.seq, seq > 0, result.input == nil else {
            throw DaemonError.invalid("Could not confirm the command. Check the conversation.")
        }
        return seq
    }
}
