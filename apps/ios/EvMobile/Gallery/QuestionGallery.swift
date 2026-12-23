#if DEBUG
    import EvKit
    import SwiftUI

    /// The question sheet as a session presents it, over a stand-in feed:
    /// two questions with described options, as fleet sessions ask, and one
    /// short question. Shows the height the sheet opens at (#1551).
    struct QuestionGallery: View {
        enum Part: String {
            case question, short = "question-short", card = "question-card"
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
                    if part == .card {
                        AsyncReplySheet(post: Self.card, model: model)
                    } else {
                        QuestionSheet(question: part == .short ? Self.short : Self.two, model: model)
                    }
                }
        }

        private static func decode(_ queries: [[String: Any]]) -> Question {
            let json: [String: Any] = ["id": "q", "questions": queries]
            guard let data = try? JSONSerialization.data(withJSONObject: json),
                  let question = try? JSONDecoder().decode(Question.self, from: data)
            else { fatalError("a gallery question that does not decode") }
            return question
        }

        /// A long question on a card: its options and the field for the
        /// person's own words come after all of it.
        static let card: AsyncPost = {
            let json: [String: Any] = ["id": "q", "questions": [[
                "question": "May I close these three issues: #2106 (question Markdown moved out of paint, "
                    + "c8faeefc4), #2091 (unchanged expiry copy removed, a4ad6c45f), and #2008 (recovered pod "
                    + "data-loss path fixed, f27dbb775)? #2106 has no new timing run; #2008 still has a separate "
                    + "idle-timer issue. No other issue would close.",
                "options": [
                    ["title": "Approve all three"], ["title": "Keep them open"],
                    ["title": "Approve only the issue numbers I specify"],
                ],
            ]]]
            guard let data = try? JSONSerialization.data(withJSONObject: json),
                  let post = try? JSONDecoder().decode(AsyncPost.self, from: data)
            else { fatalError("a gallery card that does not decode") }
            return post
        }()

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
