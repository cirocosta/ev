import EvKit
import Foundation
import Observation

/// One open session: its folded event stream and the commands we send.
@MainActor @Observable
final class SessionModel {
    let client: EvClient
    let id: String
    private(set) var info: SessionInfo?
    private(set) var transcript = Transcript()
    private(set) var connection: Connection = .connecting
    /// Bumps when an approval or question starts waiting, for haptics.
    private(set) var attentionTick = 0
    /// Set by the first `live` frame, which the server sends after the
    /// replay of the log: the feed then holds the whole session.
    private(set) var replayed = false
    var error: String?

    enum Connection: Equatable {
        case connecting
        case live
        case reconnecting
        case failed(String)
    }

    init(client: EvClient, id: String, info: SessionInfo?) {
        self.client = client
        self.id = id
        self.info = info
    }

    /// Follows the stream until the task is cancelled.
    func follow() async {
        async let entry: Void = refreshInfo()
        for await element in client.follow(id, after: transcript.cursor) {
            switch element {
            case .connected:
                connection = .live
            case .disconnected:
                connection = .reconnecting
            case .reset:
                transcript = Transcript()
            case let .event(e):
                let waiting = transcript.pendingApproval?.id ?? transcript.pendingQuestion?.id
                transcript.apply(e)
                if case .live = e.payload, !replayed {
                    replayed = true
                }
                let now = transcript.pendingApproval?.id ?? transcript.pendingQuestion?.id
                if let now, now != waiting {
                    attentionTick += 1
                }
                if case .turnEnd = e.payload {
                    await refreshInfo()
                }
                if case .settings = e.payload {
                    await refreshInfo()
                }
            case let .failed(e):
                connection = .failed(e.localizedDescription)
            }
        }
        _ = await entry
    }

    func refreshInfo() async {
        if var s = try? await client.session(id) {
            s.projectName = info?.projectName ?? ""
            info = s
        }
    }

    var title: String {
        info?.displayTitle ?? "Session"
    }

    // MARK: commands

    func send(_ text: String, mode: Command.InputMode, attachments: [Attachment] = []) async -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty || !attachments.isEmpty else { return false }
        return await run(.submit(id: EvID.make(), text: trimmed, mode: mode, attachments: attachments))
    }

    func interrupt() async {
        await run(.interrupt(turn: transcript.runningTurn))
    }

    func decide(_ approval: Approval, approved: Bool, reason: String? = nil) async {
        await run(.decide(approval: approval.id, approved: approved, reason: reason))
    }

    func answer(_ question: Question, replies: [Reply]) async {
        await run(.answer(question: question.id, answers: replies))
    }

    func withdraw(_ question: Question) async {
        await run(.answer(question: question.id, answers: [], reason: "declined from ev mobile"))
    }

    func discard(_ input: Input) async {
        await run(.discard(input: input.id))
    }

    func upload(_ data: Data, mime: String, name: String) async -> Attachment? {
        do {
            return try await client.uploadBlob(id, data: data, mime: mime, name: name)
        } catch {
            self.error = error.localizedDescription
            return nil
        }
    }

    @discardableResult
    private func run(_ command: Command) async -> Bool {
        do {
            try await client.commandClaiming(id, command)
            error = nil
            return true
        } catch {
            self.error = error.localizedDescription
            return false
        }
    }
}
