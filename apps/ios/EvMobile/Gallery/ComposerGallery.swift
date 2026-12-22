#if DEBUG
    import EvKit
    import SwiftUI

    /// The two places a task is written, as pages of their own, to try at
    /// any text size with the keyboard up (#1542): the new session page of
    /// a machine whose server cannot be reached, so Start fails and says
    /// why; a session's bar during a turn, with a question waiting and
    /// an error longer than the bar shows; and the same bar where the
    /// question arrives while the person types, once the draft is long.
    struct ComposerGallery: View {
        enum Part: String {
            case newSession = "new-session"
            case session = "composer"
            case arriving = "composer-arriving"
        }

        let part: Part
        @State private var sessions: SessionsModel?
        @State private var model: SessionModel?
        @State private var opening = Launch.Opening.typing
        @State private var draft = ""
        @State private var attachments: [Attachment] = []
        @State private var uploads = 0
        @State private var intent = Composer.DraftIntent()
        @State private var answering: Question?
        @State private var live = LiveVoice()
        @State private var keyboardTop: CGFloat?

        private static let server = URL(string: "http://gallery.test:7448#toronto-ev")!

        var body: some View {
            NavigationStack {
                switch part {
                case .newSession:
                    if let sessions {
                        NewSessionView(
                            opening: $opening, model: sessions, scope: .all, open: { _ in }, showSessions: {}
                        )
                    }
                case .session, .arriving:
                    // as a session places its bar: over the feed, which
                    // gives it the height it asks for.
                    Theme.background.ignoresSafeArea()
                        .overlay { Text("The feed").foregroundStyle(Theme.inkDim) }
                        .safeAreaBar(edge: .bottom, spacing: 0) {
                            if let model {
                                SessionBar(
                                    model: model, live: live, draft: $draft, attachments: $attachments,
                                    answering: $answering, uploads: $uploads, intent: $intent
                                ) {}
                                    .readingWidth()
                            }
                        }
                        .navigationTitle("A session")
                        .navigationBarTitleDisplayMode(.inline)
                }
            }
            .background(alignment: .topLeading) {
                KeyboardBoundary(top: $keyboardTop).frame(width: 0, height: 0)
            }
            .overlay(alignment: .topLeading) {
                Text("Keyboard top")
                    .foregroundStyle(.clear)
                    .frame(width: 1, height: 1)
                    .clipped()
                    .allowsHitTesting(false)
                    .accessibilityIdentifier("keyboard-top")
                    .accessibilityValue(keyboardTop.map { String(describing: $0) } ?? "hidden")
            }
            .task {
                switch part {
                case .newSession:
                    guard sessions == nil else { return }
                    // the machine answers with no session; what Start sends
                    // goes to an address that does not resolve.
                    let client = EvClient(endpoint: Endpoint(baseURL: Self.server, token: ""))
                    let made = SessionsModel(clients: [client]) { _, _, _, _ in
                        SessionsModel.Fetched(sessions: [], projects: [:])
                    }
                    sessions = made
                    await made.refresh()
                case .session, .arriving:
                    guard model == nil else { return }
                    model = Self.session(asked: part == .session)
                }
            }
            // as a session does: the sheet takes the question, and the bar
            // keeps the draft.
            .sheet(item: $answering) { QuestionSheet(question: $0, model: model ?? Self.session(asked: false)) }
            .onChange(of: draft.count > 20) { _, long in
                guard part == .arriving, long, let model, model.state.pendingQuestion == nil else { return }
                Self.deliver([Self.asked(seq: 2)], to: model)
            }
        }

        /// A question event, as the session's stream sends it.
        private static func asked(seq: Int) -> String {
            let question = #"{"id":"q1","call_id":"c1","questions":[{"question":"Which framework should the "#
                + #"settings page use, given the app has no front end yet?","options":[{"title":"React"},"#
                + #"{"title":"Vue"}]}]}"#
            return #"{"seq":\#(seq),"time":"2026-11-25T10:00:01Z","type":"question","question":\#(question)}"#
        }

        private static func deliver(_ lines: [String], to model: SessionModel) {
            for line in lines {
                if let event = try? JSONDecoder().decode(Event.self, from: Data(line.utf8)) {
                    model.receive(.event(event))
                }
            }
        }

        /// A session during a turn; `asked`, with its question already waiting.
        private static func session(asked: Bool) -> SessionModel {
            let client = EvClient(endpoint: Endpoint(baseURL: server, token: ""))
            let model = SessionModel(client: client, id: "gallery", info: nil) { _ in }
            model.supportsSessionInputs = true
            let session = #"{"seq":0,"type":"session","session":{"id":"gallery","incarnation":"fixture"}}"#
            let start = #"{"seq":1,"time":"2026-11-25T10:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#
            let live = #"{"type":"live","live":{"text":"","controller":""}}"#
            deliver(asked ? [session, start, Self.asked(seq: 2), live] : [session, start, live], to: model)
            model.error = ErrorText(
                summary: "Could not send the message: the machine closed the connection before it answered. "
                    + "Your words are kept in the draft; send them again when the machine is back."
            )
            return model
        }
    }
#endif
