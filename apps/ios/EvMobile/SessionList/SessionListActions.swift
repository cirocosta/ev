import EvKit
import Foundation

extension SessionsModel {
    /// Decides the approval the row shows; the server refuses a stale one.
    func decide(_ s: SessionInfo, approved: Bool) async {
        guard let approval = s.approval else { return }
        await run(s, .decide(approval: approval.id, approved: approved))
    }

    /// Answers a one-query question with one of its options.
    func answer(_ s: SessionInfo, option: Int) async {
        guard let question = s.question else { return }
        await run(s, .answer(question: question.id, answers: [Reply(options: [option])]))
    }

    private func run(_ s: SessionInfo, _ command: Command) async {
        guard let client = client(for: s.server) else { return }
        do {
            try await client.commandClaiming(s.id, command)
            failure = nil
            await refresh()
        } catch {
            failure = ErrorText(error)?.of(Self.name(of: command)) ?? failure
        }
    }

    /// What a command is called where it fails.
    private static func name(of command: Command) -> String {
        switch command {
        case .decide: "Could not send the decision"
        case .answer: "Could not send the answer"
        default: "That did not go through"
        }
    }

    /// Keep the displayed pairing, turn and incarnation through a control refusal.
    func stop(
        client: EvClient, session: String, turn: String, incarnation: String,
        available: () -> Bool = { true }
    ) async throws {
        guard !turn.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else {
            throw EvError(
                status: 0,
                code: "identity_unavailable",
                message: "The turn or session identity is unavailable."
            )
        }
        func check() throws {
            guard self.client(for: client.endpoint.baseURL) === client,
                  machines.first(where: { $0.id == client.endpoint.baseURL })?.info?.supportsSessionInputs == true,
                  available()
            else {
                throw EvError(
                    status: 0,
                    code: "pairing_changed",
                    message: "The machine pairing or capability changed. Refresh and try again."
                )
            }
        }
        try check()
        do {
            try await client.command(session, .interrupt(turn: turn, expectedIncarnation: incarnation))
        } catch let error as EvError where error.status == 409 && error.code == "not_controller" {
            try check()
            try await client.command(
                session,
                .interrupt(turn: turn, takeControl: true, expectedIncarnation: incarnation)
            )
        }
    }

    func interrupt(_ s: SessionInfo, client: EvClient?) async {
        guard let client, client.endpoint.baseURL == s.server else {
            failure = ErrorText(summary: "The machine pairing changed. Refresh and try again.")
            return
        }
        do {
            try await stop(client: client, session: s.id, turn: s.turn, incarnation: s.incarnation)
            failure = nil
            await refresh()
        } catch {
            failure = ErrorText(error)?.of("Could not stop the turn") ?? failure
        }
    }
}
