@testable import ev
import EvKit
import Foundation
import Testing

private let server = URL(string: "http://a:7448")!
private let pull = EvClient.Repository(pullRequest: "https://github.com/cirocosta/ev/pull/123")

@Test
func aPageStartedFromAPullRequestKeepsItsDraftOnAWidgetLaunch() {
    // a widget launch leaves a new session page as it is, with its draft;
    // one started from a pull request is such a page too.
    #expect(Route.new(.all).composes)
    #expect(Route.prepared(server, pull, draft: nil).composes)
    #expect(!Route.sessions(.all).composes)
}

@Test
func aPageStartedFromAPullRequestBeginsTyping() {
    // a capture request belongs to the launch that asked for it: one left
    // on does not start a room or dictation on a pull request's page.
    for pending in [Launch.Opening.typing, .dictation, .live] {
        #expect(Route.prepared(server, pull, draft: nil).opening(pending: pending) == .typing)
    }
    // the page a launch asked for still takes its request.
    #expect(Route.new(.all).opening(pending: .live) == .live)
}
