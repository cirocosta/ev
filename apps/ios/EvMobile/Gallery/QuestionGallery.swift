#if DEBUG
    import EvKit
    import SwiftUI

    /// The question sheet as a session presents it, over a stand-in feed:
    /// two questions with described options, as fleet sessions ask, and one
    /// short question. Shows the height the sheet opens at (#1551).
    struct QuestionGallery: View {
        enum Part: String {
            case question, short = "question-short"
        }

        let part: Part
        private let model = Self.caughtUp()

        /// A session whose feed is in, so the sheet can send.
        private static func caughtUp() -> SessionModel {
            let model = SessionModel(
                client: EvClient(endpoint: Endpoint(baseURL: URL(string: "http://gallery.test:7448")!, token: "")),
                id: "gallery", info: nil, submit: { _ in }
            )
            let live = #"{"type":"live","live":{"text":"","controller":""}}"#
            if let event = try? JSONDecoder().decode(Event.self, from: Data(live.utf8)) {
                model.receive(.event(event))
            }
            return model
        }

        var body: some View {
            Text("The feed")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .sheet(isPresented: .constant(true)) {
                    QuestionSheet(question: part == .short ? Self.short : Self.two, model: model)
                }
        }

        private static func decode(_ queries: [[String: Any]]) -> Question {
            let json: [String: Any] = ["id": "q", "questions": queries]
            guard let data = try? JSONSerialization.data(withJSONObject: json),
                  let question = try? JSONDecoder().decode(Question.self, from: data)
            else { fatalError("a gallery question that does not decode") }
            return question
        }

        static let two = decode([
            [
                "question": "The exact Linux gate fails on 80 diagnostics in ev-draw alone, mostly in the opt-in "
                    + "EGL/SDL renderer. Several concern numeric conversions and exact pixel comparisons where "
                    + "changing the code can change behavior. Which scope do you want?",
                "options": [
                    [
                        "title": "Split the Linux work",
                        "recommended": true,
                        "description":
                            "Keep the shared-crate lint fixes separate; track the renderer cleanup as a follow-up.",
                    ],
                    [
                        "title": "Keep the full Linux gate in scope",
                        "description":
                            "Include the renderer, with narrowly justified allowances where a fix is not equivalent.",
                    ],
                ],
            ],
            [
                "question": "Which GitHub issue should I read and cite?",
                "options": [
                    ["title": "Use the companion PR", "description": "Reference it without closing a tracking issue."],
                    ["title": "File a new issue first"],
                ],
            ],
        ])

        static let short = decode([
            ["question": "Push now?", "options": [["title": "Yes"], ["title": "No"]]],
        ])
    }
#endif
