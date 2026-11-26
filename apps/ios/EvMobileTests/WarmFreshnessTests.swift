@testable import ev
import EvKit
import Foundation
import Testing

// What a warm open pull request list says of its first page (#1514).

private let now = Date(timeIntervalSince1970: 1_800_000_000)

@Test
func aLoadingFirstPageSaysItIsLoadingNotEmpty() {
    let loading = GitHub.Freshness(fetchedAt: nil, stale: false, checking: true)
    #expect(WarmFreshness.caption(loading, checking: false, now: now) == "Loading from GitHub")
}

@Test
func aStaleFirstPageSaysHowOldItIs() {
    let stale = GitHub.Freshness(fetchedAt: now.addingTimeInterval(-720), stale: true, checking: false)
    let caption = WarmFreshness.caption(stale, checking: false, now: now)
    #expect(caption.hasPrefix("May be out of date, checked "))
    #expect(caption.contains("12"))
}

@Test
func aCheckInFlightKeepsTheLastCheckInView() {
    let fresh = GitHub.Freshness(fetchedAt: now.addingTimeInterval(-60), stale: false, checking: false)
    #expect(WarmFreshness.caption(fresh, checking: false, now: now).hasPrefix("Checked "))
    #expect(WarmFreshness.caption(fresh, checking: true, now: now).hasPrefix("Checking GitHub, last checked "))
}

@Test
func aServerClockAheadIsNotInTheFuture() {
    let ahead = GitHub.Freshness(fetchedAt: now.addingTimeInterval(30), stale: false, checking: false)
    let caption = WarmFreshness.caption(ahead, checking: false, now: now)
    #expect(!caption.contains("in "), "\(caption)")
}

@Test
func aFailedCheckWithNoTimeSaysItFailedNotThatItWasNeverTried() {
    let failed = GitHub.Freshness(fetchedAt: nil, stale: true, checking: false)
    #expect(WarmFreshness.caption(failed, checking: false, now: now) == "Could not check GitHub")
}

@Test
func aCheckThisMinuteSaysJustNow() {
    let fresh = GitHub.Freshness(fetchedAt: now.addingTimeInterval(-5), stale: false, checking: false)
    #expect(WarmFreshness.caption(fresh, checking: false, now: now) == "Checked just now")
}
