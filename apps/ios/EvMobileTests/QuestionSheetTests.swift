@testable import ev
import EvKit
import Foundation
import Testing

private func question(_ queries: [[String: Any]]) throws -> Question {
    try JSONDecoder().decode(
        Question.self, from: JSONSerialization.data(withJSONObject: ["id": "q", "questions": queries])
    )
}

/// The sheet opens at medium only when the whole question shows there:
/// one short question with a few bare options. A described option, a
/// hint, a long question or a second one opens it tall, so the options are
/// in view without a drag (#1551).
@Test func aQuestionOpensTallWhenItWouldNotFit() throws {
    let bare = [["title": "Yes"], ["title": "No"]]
    #expect(try QuestionSheet.fitsMedium(question([["question": "Push now?", "options": bare]])))
    let described = [["title": "Yes", "description": "Commit and open the PR"], ["title": "No"]]
    #expect(try !QuestionSheet.fitsMedium(question([["question": "Push now?", "options": described]])))
    #expect(try !QuestionSheet.fitsMedium(question([["question": "Push now?", "hint": "h", "options": bare]])))
    let long = String(repeating: "word ", count: 40)
    #expect(try !QuestionSheet.fitsMedium(question([["question": long, "options": bare]])))
    let two = [["question": "A?", "options": bare], ["question": "B?", "options": bare]]
    #expect(try !QuestionSheet.fitsMedium(question(two)))
}
