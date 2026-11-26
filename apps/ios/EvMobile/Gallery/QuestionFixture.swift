#if DEBUG
    import EvKit
    import SwiftUI

    /// A session page in miniature, without a server: a running turn waits
    /// on one question, the bar and the question sheet are the session's
    /// own, and a stand-in server records what it is sent as the real one
    /// does (#1547, #1569). A message sent meanwhile is recorded queued; an
    /// answer is recorded, then the queued message is delivered and the
    /// turn ends. `EV_QUESTION_FIXTURE=1` opens it in place of the app;
    /// `refuse` refuses the first answer, and `hold` takes answers, each
    /// after five seconds, long enough to close the sheet and open it again; `elsewhere` withdraws the
    /// question, as another client would, once a choice is made in the
    /// open sheet.
    struct QuestionFixture: View {
        @State private var model: SessionModel?
        @State private var server: Server?
        @State private var draft = ""
        @State private var attachments: [Attachment] = []
        @State private var answering: Question?
        @State private var live = LiveVoice()

        var body: some View {
            NavigationStack {
                Group {
                    if let model {
                        Stages(model: model)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                .background { Theme.background.ignoresSafeArea() }
                // as the session page places its bar and presents the sheet.
                .safeAreaBar(edge: .bottom, spacing: 0) {
                    if let model {
                        SessionBar(
                            model: model, live: live, draft: $draft, attachments: $attachments,
                            answering: $answering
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
                if Self.mode == "elsewhere", chosen?.contains(where: { !$0.isEmpty }) == true {
                    server?.withdrawElsewhere()
                }
            }
            .task {
                guard model == nil else { return }
                let held = Self.mode == "refuse" || Self.mode == "hold"
                let server = Server(refusals: Self.mode == "refuse" ? 1 : 0, answerDelay: .seconds(held ? 5 : 0))
                (self.server, model) = (server, server.session())
            }
        }

        private static let mode = ProcessInfo.processInfo.environment["EV_QUESTION_FIXTURE"]

        /// What the journal holds, by stage and id, for a test to read.
        private struct Stages: View {
            let model: SessionModel

            var body: some View {
                let users = model.blocks.compactMap { block -> UserItem? in
                    if case let .item(item) = block, case let .user(user) = item.kind {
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
                }
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
                .padding(Space.block)
            }
        }

        /// Records commands as the server's journal would.
        @MainActor
        private final class Server {
            private var seq: UInt64 = 0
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
                self.model = model
                record(#""type":"turn.start","turn_start":{"id":"t1"}"#)
                record(
                    #""type":"question","question":{"id":"q1","questions":[{"question":"Red or blue?","#
                        + #""options":[{"title":"Red"},{"title":"Blue"}]}]}"#
                )
                receive(#"{"type":"live","live":{"text":"","controller":""}}"#)
                return model
            }

            /// Another client withdraws the question.
            func withdrawElsewhere() {
                record(#""type":"answer","answer":{"question":"q1","answers":[],"reason":"declined from ev"}"#)
            }

            private func take(_ command: Command) async throws {
                // the server answers after a moment, as over a network.
                try await Task.sleep(for: .milliseconds(300))
                switch command {
                case let .submit(id, text, mode, _, turn):
                    queued.append((id, text))
                    let steer = turn.map { #","turn":"\#($0)""# } ?? ""
                    record(
                        #""type":"input","input":{"id":"\#(id)","text":"\#(text)","mode":"\#(mode.rawValue)"\#(steer)}"#
                    )
                case let .answer(question, answers, _, _):
                    try await Task.sleep(for: answerDelay)
                    if refusals > 0 {
                        refusals -= 1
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
                receive(#"{"seq":\#(seq),"time":"2026-11-26T10:00:00Z",\#(body)}"#)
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
