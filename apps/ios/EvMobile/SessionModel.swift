import EvKit
import Foundation
import Observation

/// One open session: its folded event stream and the commands we send.
@MainActor @Observable
final class SessionModel {
    let client: EvClient
    let id: String
    private(set) var info: SessionInfo?
    /// The fold of the stream. Views read the derived values below, so a
    /// streamed token does not re-render the whole history.
    @ObservationIgnored private(set) var transcript = Transcript()
    /// The feed's rows, rebuilt only when a durable record changes them.
    private(set) var blocks: [FeedBlock] = []
    /// The text the current model call streamed so far.
    private(set) var streamedText = ""
    /// Bumps with each change to `streamedText`, a cheap scroll trigger.
    private(set) var streamRevision = 0
    private(set) var state = State()

    /// What the session is doing now, published only when it changes.
    struct State: Equatable {
        var runningTurn: String?
        var pendingApproval: Approval?
        var pendingQuestion: Question?
        var activity = ""
        var endedTurns = 0
        var itemCount = 0
        /// A running tool already shows progress on its own line.
        var toolRuns = false

        var isRunning: Bool {
            runningTurn != nil
        }
    }

    private(set) var connection: Connection = .connecting
    /// Bumps when an approval or question starts waiting, for haptics.
    private(set) var attentionTick = 0
    /// Set by the first `live` frame, which the server sends after the
    /// replay of the log: the feed then holds the whole session.
    private(set) var replayed = false
    /// The stream has replayed what it missed since it last connected;
    /// before that, a waiting approval may already be decided.
    private(set) var caughtUp = false
    /// The last submission the server may not have recorded, kept so a
    /// retry of the same message reuses its id and cannot run twice.
    private var unconfirmed: (id: String, text: String, mode: Command.InputMode, refs: [String])?
    private var infoRefresh: Task<Void, Never>?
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
                // the stream is open, but live only once it has caught up.
                break
            case .disconnected:
                connection = .reconnecting
                caughtUp = false
            case .reset:
                transcript = Transcript()
                caughtUp = false
                publish(rows: true)
            case let .event(e):
                let waiting = transcript.pendingApproval?.id ?? transcript.pendingQuestion?.id
                transcript.apply(e)
                switch e.payload {
                case .text, .live, .status, .control, .ping:
                    publish(rows: false)
                default:
                    publish(rows: true)
                }
                switch e.payload {
                case .live:
                    replayed = true
                    caughtUp = true
                    connection = .live
                case .turnEnd, .settings:
                    scheduleInfoRefresh()
                default:
                    break
                }
                let now = transcript.pendingApproval?.id ?? transcript.pendingQuestion?.id
                if caughtUp, let now, now != waiting {
                    attentionTick += 1
                }
            case let .failed(e):
                connection = .failed(e.localizedDescription)
            }
        }
        _ = await entry
    }

    private func publish(rows: Bool) {
        if rows {
            blocks = transcript.blocks
        }
        let text = transcript.streamed.text
        if text != streamedText {
            streamedText = text
            streamRevision += 1
        }
        var next = State(
            runningTurn: transcript.runningTurn,
            pendingApproval: transcript.pendingApproval,
            pendingQuestion: transcript.pendingQuestion,
            activity: transcript.activity,
            endedTurns: transcript.endedTurns,
            itemCount: transcript.items.count,
        )
        if case let .tool(tool)? = transcript.items.last?.kind {
            next.toolRuns = tool.isRunning && !tool.isBackground
        }
        if next != state {
            state = next
        }
    }

    /// Refreshes the entry once for a burst of records, off the event
    /// loop, so a replay never waits on a request per record.
    private func scheduleInfoRefresh() {
        guard infoRefresh == nil else { return }
        infoRefresh = Task {
            try? await Task.sleep(for: .milliseconds(400))
            await refreshInfo()
            infoRefresh = nil
        }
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
        let refs = attachments.map(\.ref)
        // the same message after a failure keeps its id: if the server did
        // record it, the repeat answers 200 without a second input.
        let id = unconfirmed.flatMap { $0.text == trimmed && $0.mode == mode && $0.refs == refs ? $0.id : nil } ?? EvID.make()
        unconfirmed = (id, trimmed, mode, refs)
        let turn = mode == .steer ? transcript.runningTurn : nil
        do {
            try await client.commandClaiming(self.id, .submit(id: id, text: trimmed, mode: mode, attachments: attachments, turn: turn))
        } catch let e as EvError where e.code == "conflict" && turn != nil {
            // the turn we steered ended first; the message still belongs to
            // the session, so it waits for the next turn instead.
            unconfirmed = nil
            return await send(text, mode: .queue, attachments: attachments)
        } catch {
            self.error = error.localizedDescription
            return false
        }
        unconfirmed = nil
        error = nil
        return true
    }

    func interrupt() async {
        await run(.interrupt(turn: transcript.runningTurn))
    }

    func decide(_ approval: Approval, approved: Bool, reason: String? = nil) async {
        await run(.decide(approval: approval.id, approved: approved, reason: reason))
    }

    @discardableResult
    func answer(_ question: Question, replies: [Reply]) async -> Bool {
        await run(.answer(question: question.id, answers: replies))
    }

    @discardableResult
    func withdraw(_ question: Question) async -> Bool {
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
