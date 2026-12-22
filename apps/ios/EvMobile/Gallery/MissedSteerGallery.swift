#if DEBUG
    import EvKit
    import SwiftUI

    /// A steer for turn A, an image and no words, refused because A ended,
    /// with turn B running (#1559). The bar says so and offers Edit, which
    /// hands the image back to a draft that can go After This Turn. What the
    /// session was last sent is shown, so a test can read the mode chosen.
    struct MissedSteerGallery: View {
        @State private var log = SentLog()
        @State private var model: SessionModel?
        @State private var draft = ""
        @State private var attachments: [Attachment] = []
        @State private var uploads = 0
        @State private var intent = Composer.DraftIntent()
        @State private var answering: Question?
        @State private var live = LiveVoice()

        var body: some View {
            VStack(alignment: .leading, spacing: Space.block) {
                Text(log.last)
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .accessibilityIdentifier("gallery-sent")
                if let model {
                    SessionBar(
                        model: model, live: live, draft: $draft, attachments: $attachments, answering: $answering,
                        uploads: $uploads, intent: $intent
                    ) {}
                }
            }
            .task {
                guard model == nil else { return }
                model = Self.make(log)
            }
        }

        private static func make(_ log: SentLog) -> SessionModel {
            let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://gallery.test:7448")!, token: ""))
            let model = SessionModel(client: client, id: "gallery", info: nil) { command in
                let steers = await log.note(command)
                if steers {
                    throw EvError(
                        status: 409,
                        code: "conflict",
                        message: "the turn ended",
                        reason: "steer_turn_mismatch"
                    )
                }
            }
            model.supportsSessionInputs = true
            model.receive(.named("gallery-lineage"))
            for line in [
                #"{"seq":0,"type":"session","session":{"id":"gallery","incarnation":"fixture"}}"#,
                #"{"seq":1,"time":"2026-11-25T10:00:00Z","type":"turn.start","turn_start":{"id":"tB"}}"#,
                #"{"type":"live","live":{"text":"","controller":""}}"#,
            ] {
                if let event = try? JSONDecoder().decode(Event.self, from: Data(line.utf8)) {
                    model.receive(.event(event))
                }
            }
            let image = Attachment(ref: "gallery-image", name: "screenshot.png", mime: "image/png", width: 4, height: 4)
            model.rememberDraftAttachments([image], incarnation: "fixture")
            model.send("", mode: .steer("tA"), attachments: [image])
            return model
        }
    }

    /// The mode of what the session was last sent.
    @MainActor @Observable
    final class SentLog {
        var last = "nothing sent"

        /// Notes `command`; whether it steers.
        func note(_ command: Command) -> Bool {
            let json = (try? JSONEncoder().encode(command)).flatMap { String(data: $0, encoding: .utf8) } ?? ""
            let steers = json.contains(#""mode":"steer""#)
            last = steers ? "sent: steer" : json.contains(#""mode":"queue""#) ? "sent: queue" : "sent: other"
            return steers
        }
    }
#endif
