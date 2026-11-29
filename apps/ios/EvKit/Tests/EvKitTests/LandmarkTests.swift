@testable import EvKit
import Foundation
import Testing

private func item(_ id: String, _ kind: FeedItem.Kind) -> FeedItem {
    FeedItem(id: id, seq: 0, time: "", kind: kind)
}

private func user(_ id: String, _ fields: String, _ state: UserItem.State = .delivered) throws -> FeedItem {
    let input = try JSONDecoder().decode(Input.self, from: Data(#"{"id":"\#(id)",\#(fields)}"#.utf8))
    return item(id, .user(UserItem(input: input, state: state)))
}

/// The landmarks of a long session (#1423): what the person sent, the
/// plans accepted and the parts of the goal finished, read from the rows
/// already folded, by their stable row ids, so a jump lands on the
/// recorded row. Queued and withdrawn messages, compaction, blank input,
/// prose and tools are no landmarks.
@Test func landmarksAreSentMessagesAcceptedPlansAndFinishedGoalParts() throws {
    let rows = try [
        user("u1", #""text":"Add the retry button""#),
        item("a1", .assistant("Looking.")),
        user("p1", #""text":"Implement it","implementation":{"content":"1. wire it"}"#),
        item("m1", .milestone("The retry button is wired")),
        user("u2", #""text":"  \n""#),
        user("u3", #""text":"and a test""#, .queued),
        user("u4", #""text":"drop it""#, .discarded("withdrawn")),
        user("c1", #""text":"summary of the conversation","compact":true"#),
        user("u5", #""text":"Now the docs\nwith a second line""#),
    ]
    let marks = Landmark.of(rows)
    #expect(marks.map(\.id) == ["u1", "p1", "m1", "u5"])
    #expect(marks.map(\.kind) == [.message, .plan, .milestone, .message])
    #expect(marks.map(\.title) == ["Add the retry button", "Implement it", "The retry button is wired", "Now the docs"])
}
