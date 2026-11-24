@testable import ev
import EvKit
import Foundation
import Testing

private let server = URL(string: "http://a:7448")!
private let pull = "https://github.com/cirocosta/ev/pull/123"

@Test
func aPageStartedFromAPullRequestKeepsItsDraftOnAWidgetLaunch() {
    // a widget launch leaves a new session page as it is, with its draft;
    // one started from a pull request is such a page too.
    #expect(Route.new(.all).composes)
    #expect(Route.pull(server, pull).composes)
    #expect(!Route.sessions(.all).composes)
}
