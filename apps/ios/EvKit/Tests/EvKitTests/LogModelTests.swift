@testable import EvKit
import Foundation
import Testing

private let server = URL(string: "http://127.0.0.1:7448")!
private let repo = GitHub.Repository(owner: "o", name: "r")

struct LogModelTests {
    private func key(attempt: Int, job: Int, head: String = "h1") -> GitHub.JobKey {
        GitHub.JobKey(server: server, repository: repo, headSha: head, runId: 9, attempt: attempt, jobId: job)
    }

    private func log(attempt: Int, job: Int, text: String) -> GitHub.Log {
        GitHub.Log(
            job: GitHub.Job(
                id: job,
                runId: 9,
                attempt: attempt,
                name: "lint",
                status: "completed",
                conclusion: "failure"
            ),
            state: "readable",
            segment: GitHub.Segment(
                offset: 0,
                end: text.utf8.count,
                total: text.utf8.count,
                errorOffset: nil,
                text: text
            )
        )
    }

    @Test func anOldAttemptsLogCannotReplaceTheRerunOnScreen() throws {
        var model = GitHub.LogModel()
        let old = model.select(key(attempt: 1, job: 501))
        let rerun = model.select(key(attempt: 2, job: 502))
        let r4 = model.apply(rerun, .success(log(attempt: 2, job: 502, text: "attempt 2")))
        #expect(r4)
        let r5 = model.apply(old, .success(log(attempt: 1, job: 501, text: "attempt 1")))
        #expect(!r5)
        #expect(try model.state == .readable(#require(log(attempt: 2, job: 502, text: "attempt 2").segment)))
        #expect(model.job?.attempt == 2)
    }

    @Test func anAnswerAboutAnotherJobIsNotShown() {
        var model = GitHub.LogModel()
        let ticket = model.select(key(attempt: 2, job: 502))
        model.apply(ticket, .success(log(attempt: 1, job: 501, text: "x")))
        // said as an error, rather than shown or waited for forever.
        #expect(model.state == .failed("GitHub answered about another job or attempt"))
        #expect(model.job == nil)
    }

    @Test func earlierPageRetainsTheVisibleAnchorAndRejectsAnUnanchoredReply() throws {
        var model = GitHub.LogModel()
        _ = model.select(key(attempt: 1, job: 501))
        let earlierRequest = model.page(4, earlier: true)
        let earlier = try #require(earlierRequest)
        #expect(earlier.offset == nil)
        #expect(earlier.before == 4)
        model.apply(earlier, .success(log(attempt: 1, job: 501, text: "gap")))
        #expect(model.state == .failed("GitHub did not return the requested earlier log window"))

        let againRequest = model.retry(for: earlier.key)

        let again = try #require(againRequest)
        #expect(again.generation > earlier.generation)
        let matching = log(attempt: 1, job: 501, text: "plan")
        model.apply(again, .success(matching))
        #expect(try model.state == .readable(#require(matching.segment)))
        let laterRequest = model.page(4)
        let later = try #require(laterRequest)
        #expect(later.offset == 4)
        #expect(later.before == nil)
    }

    @Test func retryKeepsTheFailedWindowAndFencesOldReplies() throws {
        let current = key(attempt: 1, job: 501)
        let moved = key(attempt: 2, job: 502)
        let paths: [Bool?] = [nil, false, true]
        for earlier in paths {
            var model = GitHub.LogModel()
            let initial = model.select(current)
            let ticket: GitHub.LogTicket
            if let earlier {
                let retryRequest = model.page(4, earlier: earlier)
                ticket = try #require(retryRequest)
            } else {
                ticket = initial
            }
            var failed = log(attempt: 1, job: 501, text: "")
            failed.state = "error"
            let failedApplied = model.apply(ticket, .success(failed))
            #expect(failedApplied)
            #expect(model.retry(for: moved) == nil)
            let retryRequest = model.retry(for: current)
            let retry = try #require(retryRequest)
            #expect(retry.key == ticket.key)
            #expect(retry.offset == ticket.offset)
            #expect(ticket.loadsAnnotations == (earlier == nil))
            #expect(retry.loadsAnnotations == ticket.loadsAnnotations)
            #expect(retry.before == ticket.before)
            #expect(retry.generation > ticket.generation)
            #expect(model.state == .loading)
            let staleApplied = model.apply(ticket, .success(failed))
            #expect(!staleApplied)
            _ = model.select(moved)
            let retryApplied = model.apply(retry, .success(failed))
            #expect(!retryApplied)
        }
    }

    @Test func invalidPageBoundsAreNotDisplayed() throws {
        let current = key(attempt: 1, job: 501)
        var model = GitHub.LogModel()
        _ = model.select(current)
        let beforeRequest = model.page(4, earlier: true)
        let before = try #require(beforeRequest)
        var empty = log(attempt: 1, job: 501, text: "")
        empty.segment = GitHub.Segment(offset: 4, end: 4, total: 8, errorOffset: nil, text: "")
        let emptyApplied = model.apply(before, .success(empty))
        #expect(emptyApplied)
        #expect(model.state == .failed("GitHub did not return the requested earlier log window"))
        let offsetRequest = model.page(4)
        let offset = try #require(offsetRequest)
        let offsetApplied = model.apply(offset, .success(log(attempt: 1, job: 501, text: "offset zero")))
        #expect(offsetApplied)
        #expect(model.state == .failed("GitHub did not return the requested later log window"))
    }

    private let current = GitHub.JobKey(
        server: server,
        repository: repo,
        headSha: "h1",
        runId: 9,
        attempt: 1,
        jobId: 501
    )

    private func window(_ offset: Int, _ end: Int, attempt: Int = 1) -> GitHub.Log {
        var answer = log(attempt: attempt, job: 501, text: "")
        answer.segment = GitHub.Segment(offset: offset, end: end, total: 120_000, errorOffset: 55000, text: "fixture")
        return answer
    }

    @Test func laterRetracesTheErrorCenteredWindowUsingTheDefaultRecipe() throws {
        // 120000 ASCII bytes, newlines at 29999 and 44999, ##[error] at 55000.
        // An explicit offset of 30000 snaps the right edge back to 45000.
        var model = GitHub.LogModel()
        let initial = model.select(current)
        let centered = window(30000, 79152)
        model.apply(initial, .success(centered))
        let earlierRequest = model.page(30000, earlier: true)
        let earlier = try #require(earlierRequest)
        #expect(earlier.before == 30000)
        model.apply(earlier, .success(window(0, 30000)))

        let laterRequest = model.page(30000)

        let later = try #require(laterRequest)
        #expect(later.offset == nil)
        #expect(later.before == nil)
        #expect(!later.loadsAnnotations)
        let answer = later.offset == nil ? centered : window(30000, 45000)
        model.apply(later, .success(answer))
        #expect(try model.state == .readable(#require(centered.segment)))
    }

    @Test func retracingSeveralWindowsReusesTheRecipesInBothDirections() throws {
        var model = GitHub.LogModel()
        let initial = model.select(current)
        model.apply(initial, .success(window(60, 80)))
        let aRequest = model.page(60, earlier: true)
        let a = try #require(aRequest)
        model.apply(a, .success(window(40, 60)))
        let bRequest = model.page(40, earlier: true)
        let b = try #require(bRequest)
        model.apply(b, .success(window(20, 40)))
        let cRequest = model.page(20, earlier: true)
        let c = try #require(cRequest)
        model.apply(c, .success(window(0, 20)))

        let retrace = [(20, b, window(20, 40)), (40, a, window(40, 60)), (60, initial, window(60, 80))]
        for (edge, original, answer) in retrace {
            let ticketRequest = model.page(edge)
            let ticket = try #require(ticketRequest)
            #expect(ticket.offset == original.offset)
            #expect(ticket.before == original.before)
            model.apply(ticket, .success(answer))
            #expect(try model.state == .readable(#require(answer.segment)))
        }
        let dRequest = model.page(80)
        let d = try #require(dRequest)
        #expect(d.offset == 80)
        model.apply(d, .success(window(80, 100)))
        let eRequest = model.page(100)
        let e = try #require(eRequest)
        #expect(e.offset == 100)
        model.apply(e, .success(window(100, 120)))
        for (edge, original, answer) in [(100, d, window(80, 100)), (80, initial, window(60, 80))] {
            let ticketRequest = model.page(edge, earlier: true)
            let ticket = try #require(ticketRequest)
            #expect(ticket.offset == original.offset)
            #expect(ticket.before == original.before)
            model.apply(ticket, .success(answer))
            #expect(try model.state == .readable(#require(answer.segment)))
        }
    }

    @Test func logHistoryEvictsTheOppositeEdgeWhenItReachesItsBound() throws {
        var model = GitHub.LogModel()
        let initial = model.select(current)
        model.apply(initial, .success(window(0, 1)))
        for edge in 1 ... 1024 {
            let request = model.page(edge)
            try model.apply(#require(request), .success(window(edge, edge + 1)))
        }

        // The recent recipes are still exact, but the original default
        // window has been evicted and now uses ordinary adjacent paging.
        for edge in stride(from: 1024, through: 2, by: -1) {
            let request = model.page(edge, earlier: true)
            let ticket = try #require(request)
            #expect(ticket.offset == edge - 1)
            model.apply(ticket, .success(window(edge - 1, edge)))
        }
        let evicted = model.page(1, earlier: true)
        #expect(evicted?.before == 1)
    }

    @Test func retraceRejectsEitherWrongEdgeAndRetriesTheSameRecipe() throws {
        var model = GitHub.LogModel()
        let initial = model.select(current)
        model.apply(initial, .success(window(30000, 79152)))
        let earlierRequest = model.page(30000, earlier: true)
        let earlier = try #require(earlierRequest)
        model.apply(earlier, .success(window(0, 30000)))
        let laterRequest = model.page(30000)
        var ticket = try #require(laterRequest)
        for reply in [window(30000, 45000), window(45000, 79152)] {
            let stale = ticket
            model.apply(ticket, .success(reply))
            #expect(model.state == .failed("GitHub did not return the requested visited log window"))
            let retryRequest = model.retry(for: current)
            ticket = try #require(retryRequest)
            #expect(ticket.generation > stale.generation)
            #expect(ticket.offset == initial.offset)
            #expect(ticket.before == initial.before)
            #expect(!ticket.loadsAnnotations)
            let staleApplied = model.apply(stale, .success(window(30000, 79152)))
            #expect(!staleApplied)
        }
        let centered = window(30000, 79152)
        model.apply(ticket, .success(centered))
        #expect(try model.state == .readable(#require(centered.segment)))
    }

    @Test func aSelectionSwitchDropsAnInFlightRetraceAndItsHistory() throws {
        var model = GitHub.LogModel()
        let initial = model.select(current)
        model.apply(initial, .success(window(30000, 79152)))
        let earlierRequest = model.page(30000, earlier: true)
        let earlier = try #require(earlierRequest)
        model.apply(earlier, .success(window(0, 30000)))
        let staleRequest = model.page(30000)
        let stale = try #require(staleRequest)
        #expect(stale.offset == nil)
        let rerun = model.select(key(attempt: 2, job: 501))
        model.apply(rerun, .success(window(0, 30000, attempt: 2)))
        let staleApplied = model.apply(stale, .success(window(30000, 79152)))
        #expect(!staleApplied)
        let laterRequest = model.page(30000)
        let later = try #require(laterRequest)
        #expect(later.offset == 30000)
        #expect(later.before == nil)
        let back = model.select(current)
        model.apply(back, .success(window(0, 30000)))
        let staleAppliedAfterReselect = model.apply(stale, .success(window(30000, 79152)))
        #expect(!staleAppliedAfterReselect)
        #expect(model.page(30000)?.offset == 30000)
    }

    @Test func resolvedAttemptFencesRetracingEvenWhenSelectionStartedUnknown() throws {
        let unknown = key(attempt: 0, job: 501)
        var model = GitHub.LogModel()
        let initial = model.select(unknown)
        model.apply(initial, .success(window(30000, 79152)))
        let earlierRequest = model.page(30000, earlier: true)
        try model.apply(#require(earlierRequest), .success(window(0, 30000)))
        let laterRequest = model.page(30000)
        let later = try #require(laterRequest)
        model.apply(later, .success(window(30000, 79152, attempt: 2)))
        #expect(model.state == .failed("GitHub answered about another job or attempt"))

        let retryRequest = model.retry(for: unknown)
        let centered = window(30000, 79152)
        try model.apply(#require(retryRequest), .success(centered))
        #expect(try model.state == .readable(#require(centered.segment)))
    }

    @Test func aNewHeadInvalidatesTheSelection() {
        var model = GitHub.LogModel()
        let before = model.select(key(attempt: 1, job: 501, head: "h1"))
        _ = model.select(key(attempt: 1, job: 501, head: "h2"))
        let r7 = model.apply(before, .success(log(attempt: 1, job: 501, text: "x")))
        #expect(!r7)
    }
}
