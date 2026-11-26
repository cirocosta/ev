@testable import EvKit
import Foundation
import Testing

// A page's last good read across failed refreshes (#1545): a busy GitHub
// keeps it, marked stale; a denial or a vanished item takes it away.

private let green = "passed"
private let busy = EvError(status: 503, code: "unavailable", message: "GitHub answered 502 for checks")
private let denied = EvError(status: 403, code: "forbidden", message: "the credential may not access checks")
private let at = Date(timeIntervalSince1970: 1_800_000_000)

struct RetainedTests {
    @Test func greenThenHeldRefreshThen503ThenRetryThenAccessLossThenReopen() throws {
        var checks = GitHub.Retained<String>()
        let first = checks.begin()
        let applied = checks.apply(first, .success(green), at: at)
        #expect(applied)
        #expect(checks.value == green)
        #expect(checks.isCurrent)

        // a refresh is held; a second one fails while it waits.
        let held = checks.begin()
        let refresh = checks.begin()
        checks.apply(refresh, .failure(busy), at: at + 60)
        #expect(checks.value == green, "the last read stays in view")
        #expect(!checks.isCurrent, "a failed refresh is not shown as current")
        #expect(try checks.phase == .stale(checked: at, reason: #require(ErrorText(busy))))

        // the held answer arrives late: it is not the one waited for.
        let late = checks.apply(held, .success("failed"), at: at + 61)
        #expect(!late)
        #expect(checks.value == green)

        // a retry is denied: what was read goes, with its actions.
        let retry = checks.begin()
        checks.apply(retry, .failure(denied), at: at + 120)
        #expect(checks.value == nil)
        #expect(try checks.phase == .gone(#require(ErrorText(denied))))
        #expect(!checks.isCurrent)

        // a successful reopen shows the read as current again.
        let reopen = checks.begin()
        checks.apply(reopen, .success("pending"), at: at + 180)
        #expect(checks.value == "pending")
        #expect(checks.phase == .fresh(at + 180))
        #expect(checks.isCurrent)
    }

    @Test func aReadStartedBeforeALossCannotBringItBack() {
        var checks = GitHub.Retained<String>()
        checks.apply(checks.begin(), .success(green), at: at)
        let before = checks.begin()
        checks.apply(checks.begin(), .failure(denied), at: at + 1)
        let late = checks.apply(before, .success(green), at: at + 2)
        #expect(!late)
        #expect(checks.value == nil)
    }

    @Test func aStaleReadKeepsWhenItWasLastChecked() {
        var checks = GitHub.Retained<String>()
        checks.apply(checks.begin(), .success(green), at: at)
        checks.apply(checks.begin(), .failure(busy), at: at + 60)
        checks.apply(checks.begin(), .failure(URLError(.notConnectedToInternet)), at: at + 120)
        guard case let .stale(checked, _) = checks.phase else {
            Issue.record("expected stale, got \(checks.phase)")
            return
        }
        #expect(checked == at, "the time of the last good read, not of the last try")
    }

    @Test func aFirstReadThatFailsHasNothingToKeep() throws {
        var checks = GitHub.Retained<String>()
        checks.apply(checks.begin(), .failure(busy), at: at)
        #expect(checks.value == nil)
        #expect(try checks.phase == .failed(#require(ErrorText(busy))))
    }

    @Test(arguments: [
        (EvError(status: 403, code: "forbidden", message: ""), true),
        (EvError(status: 404, code: "not_found", message: ""), true),
        (EvError(status: 401, code: "unauthorized", message: ""), true),
        // a rate limit or an outage is not a revocation.
        (EvError(status: 503, code: "unavailable", message: ""), false),
        (EvError(status: 429, code: "", message: ""), false),
        // a 403 the server did not define, as from a proxy, proves nothing.
        (EvError(status: 403, code: "", message: ""), false),
        // the head moved while the discussion was read: read again.
        (EvError(status: 409, code: "conflict", message: ""), false),
    ])
    func whatTakesAccessAway(error: EvError, loses: Bool) {
        #expect(GitHub.Retained<String>.loses(error) == loses)
    }

    @Test func aTransportErrorIsTransient() {
        #expect(!GitHub.Retained<String>.loses(URLError(.timedOut)))
    }
}
