@testable import ev
import EvKit
import Foundation
import Testing

// Fixture evidence for starting a session from a pull request (#1426).

private let a = URL(string: "http://a:7448")!
private let b = URL(string: "http://b:7448")!

@Test
func aPastedPullRequestRetriesUnderItsMachineAndId() throws {
    let pull = try #require(EvClient.Repository.pull("https://github.com/cirocosta/ev/pull/123"))
    #expect(pull.label == "cirocosta/ev#123")
    let first = Attempt.next(after: nil, repositories: [pull], project: nil, chosen: nil, target: a)
    // the stream dropped: the same request goes to the same machine and id.
    let retry = Attempt.next(after: first, repositories: [pull], project: nil, chosen: nil, target: b)
    #expect(retry == first)
    // another pull request is another session.
    let other = try #require(EvClient.Repository.pull("https://github.com/cirocosta/ev/pull/124"))
    #expect(Attempt.next(after: first, repositories: [other], project: nil, chosen: nil, target: a).id != first.id)
}
