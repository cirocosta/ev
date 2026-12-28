#if DEBUG
    import EvKit
    import SwiftUI

    /// A session page in miniature, without a server: a running turn waits
    /// on one question, the bar and the question sheet are the session's
    /// own, and a stand-in server records what it is sent as the real one
    /// does (#1547, #1569). A message sent meanwhile is recorded queued; an
    /// answer is recorded, then the queued message is delivered and the
    /// turn ends. `EV_QUESTION_FIXTURE=1` opens it in place of the app;
    /// `cancel` cancels the first answer and `refuse` refuses it.
    /// `hold` takes answers, each
    /// after five seconds, long enough to close the sheet and open it again; `elsewhere` withdraws the
    /// question, as another client would, once a choice is made in the
    /// open sheet; `replay` starts the journal over in the same life once
    /// a choice is made, and replays it, the question again (#1681);
    /// `reconnect` does so too, the replay held for four seconds;
    /// `relineage` starts it over three seconds in, and a second later the
    /// stream names another life, then holds its replay.
    struct QuestionFixture: View {
        @State private var model: SessionModel?
        @State private var server: Server?
        @State private var draft = ""
        @State private var attachments: [Attachment] = []
        @State private var uploads = 0
        @State private var intent = Composer.DraftIntent()
        @State private var answering: Question?
        @State private var live = LiveVoice()

        var body: some View {
            NavigationStack {
                Group {
                    if let model {
                        Stages(model: model, server: server)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                .background { Theme.background.ignoresSafeArea() }
                // as the session page places its bar and presents the sheet.
                .safeAreaBar(edge: .bottom, spacing: 0) {
                    if let model {
                        SessionBar(
                            model: model, live: live, draft: $draft, attachments: $attachments,
                            answering: $answering, uploads: $uploads, intent: $intent
                        ) {}
                    }
                }
                .sheet(item: $answering) { q in
                    if let model {
                        QuestionSheet(question: q, model: model)
                    }
                }
                .navigationTitle("Question Fixture")
                .navigationBarTitleDisplayMode(.inline)
            }
            .onChange(of: model?.questionDraft?.chosen) { _, chosen in
                guard chosen?.contains(where: { !$0.isEmpty }) == true else { return }
                if Self.mode == "elsewhere" {
                    server?.withdrawElsewhere()
                } else if Self.mode == "revised" {
                    server?.reviseQuestion()
                } else if Self.mode == "replay" || Self.mode == "reconnect" {
                    server?.replay(after: Self.mode == "reconnect" ? .seconds(4) : .zero)
                }
            }
            .task {
                guard model == nil else { return }
                let interrupted = Self.mode == "refuse" || Self.mode == "cancel"
                let held = interrupted || Self.mode == "hold"
                let server = Server(refusals: interrupted ? 1 : 0, answerDelay: .seconds(held ? 5 : 0))
                (self.server, model) = (server, server.session())
                if Self.mode == "relineage" {
                    await server.startOverInAnotherLife()
                }
            }
        }

        private static let mode = ProcessInfo.processInfo.environment["EV_QUESTION_FIXTURE"]

        /// What the journal holds, by stage and id, for a test to read.
        private struct Stages: View {
            let model: SessionModel
            let server: Server?

            var body: some View {
                let users = model.lines.compactMap { line -> UserItem? in
                    if case let .item(item) = line.content, case let .user(user) = item.kind {
                        return user
                    }
                    return nil
                }
                VStack(alignment: .leading, spacing: Space.item) {
                    ForEach(users, id: \.input.id) { user in
                        let state = switch user.state {
                        case .queued: "queued"
                        case .delivered: "delivered"
                        case .discarded: "withdrawn"
                        }
                        Text("\(user.input.text): \(state)")
                            .accessibilityIdentifier("stage-\(user.input.text)")
                    }
                    Text(model.state.pendingQuestion == nil ? "no question" : "question waits")
                        .accessibilityIdentifier("stage-question")
                    Text(model.state.isRunning ? "running" : "idle")
                        .accessibilityIdentifier("stage-turn")
                    if QuestionFixture.mode == "cancel", let attempts = server?.answerAttempts {
                        Text("answer attempts: \(attempts)")
                            .accessibilityIdentifier("stage-answer-attempts")
                    }
                    if let replays = server?.replays {
                        Text("replays: \(replays)")
                            .accessibilityIdentifier("stage-replays")
                    }
                    if let life = server?.life {
                        Text("life: \(life)")
                            .accessibilityIdentifier("stage-life")
                    }
                }
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
                .padding(Space.block)
            }
        }

        /// Records commands as the server's journal would. Not private:
        /// what `@Observable` adds to it names the class.
        @MainActor @Observable
        final class Server {
            private var seq: UInt64 = 0
            /// The records, for a replay; how many replays there were,
            /// once one was.
            @ObservationIgnored private var log: [String] = []
            private(set) var replays: Int?
            private(set) var answerAttempts = 0
            /// Another life the stream named, once it did.
            private(set) var life: String?
            private var queued: [(id: String, text: String)] = []
            private var refusals: Int
            private let answerDelay: Duration
            private weak var model: SessionModel?

            init(refusals: Int, answerDelay: Duration) {
                self.refusals = refusals
                self.answerDelay = answerDelay
            }

            func session() -> SessionModel {
                let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://gallery.test:7448")!, token: ""))
                let model = SessionModel(client: client, id: "fixture", info: nil) { [self] in try await take($0) }
                model.supportsSessionInputs = true
                self.model = model
                model.receive(.named("fixture-life"))
                record(#""type":"session","session":{"id":"fixture","incarnation":"fixture"}"#)
                record(#""type":"turn.start","turn_start":{"id":"t1"}"#)
                record(questionBody("Red or blue?", "Red", "Blue"))
                receive(#"{"type":"live","live":{"text":"","controller":""}}"#)
                return model
            }

            /// The journal starts over, in the same life, and its replay,
            /// in after `delay`, asks the same question again; once.
            func replay(after delay: Duration) {
                guard replays == nil, let model else { return }
                replays = 0
                model.receive(.reset)
                if delay == .zero {
                    replayed(into: model)
                } else {
                    Task {
                        try? await Task.sleep(for: delay)
                        replayed(into: model)
                    }
                }
            }

            func reviseQuestion() {
                guard replays == nil, log.count == 2 else { return }
                log[1] = line(2, questionBody("Green or gold?", "Green", "Gold"))
                replay(after: .zero)
            }

            private func questionBody(_ title: String, _ first: String, _ second: String) -> String {
                #""type":"question","question":{"id":"q1","questions":[{"question":"\#(title)","#
                    + #""options":[{"title":"\#(first)"},{"title":"\#(second)"}]}]}"#
            }

            private func replayed(into model: SessionModel) {
                model.receive(.connected)
                model.receive(.named("fixture-life"))
                log.forEach(receive)
                receive(#"{"type":"live","live":{"text":"","controller":""}}"#)
                replays = 1
            }

            /// The journal starts over, and the stream, a moment apart,
            /// connects and names another life; its replay never comes.
            /// Apart, so nothing else redraws the bar as the life is named.
            func startOverInAnotherLife() async {
                try? await Task.sleep(for: .seconds(3))
                replays = 0
                model?.receive(.reset)
                try? await Task.sleep(for: .seconds(1))
                model?.receive(.connected)
                try? await Task.sleep(for: .seconds(1))
                model?.receive(.named("another-life"))
                life = "another-life"
            }

            /// Another client withdraws the question.
            func withdrawElsewhere() {
                record(#""type":"answer","answer":{"question":"q1","answers":[],"reason":"declined from ev"}"#)
            }

            private func take(_ command: Command) async throws {
                // the server answers after a moment, as over a network.
                try await Task.sleep(for: .milliseconds(300))
                switch command {
                case let .submit(id, text, mode, _, turn), let .submitGuarded(id, text, mode, _, turn, _, _):
                    queued.append((id, text))
                    let steer = turn.map { #","turn":"\#($0)""# } ?? ""
                    record(
                        #""type":"input","input":{"id":"\#(id)","text":"\#(text)","mode":"\#(mode.rawValue)"\#(steer)}"#
                    )
                case let .answer(question, answers, _, _):
                    answerAttempts += 1
                    try await Task.sleep(for: answerDelay)
                    if refusals > 0 {
                        refusals -= 1
                        if QuestionFixture.mode == "cancel" {
                            throw URLError(.cancelled)
                        }
                        throw EvError(status: 503, code: "unavailable", message: "The server is busy.")
                    }
                    let options = answers.first?.options.map(String.init).joined(separator: ",") ?? ""
                    record(
                        #""type":"answer","answer":{"question":"\#(question)","#
                            + #""answers":[{"options":[\#(options)]}]}"#
                    )
                    // the turn goes on: what waited is delivered, then it ends.
                    for input in queued {
                        record(
                            #""type":"message","message":{"role":"user","#
                                + #""input":"\#(input.id)","text":"\#(input.text)"}"#
                        )
                    }
                    queued = []
                    record(#""type":"turn.end","turn_end":{"id":"t1","status":"done"}"#)
                default:
                    break
                }
            }

            private func record(_ body: String) {
                seq += 1
                let record = line(seq, body)
                log.append(record)
                receive(record)
            }

            private func line(_ seq: UInt64, _ body: String) -> String {
                #"{"seq":\#(seq),"time":"2026-11-26T10:00:00Z",\#(body)}"#
            }

            private func receive(_ line: String) {
                guard let event = try? JSONDecoder().decode(Event.self, from: Data(line.utf8)) else {
                    fatalError("a fixture record that does not decode: \(line)")
                }
                model?.receive(.event(event))
            }
        }
    }
#endif
