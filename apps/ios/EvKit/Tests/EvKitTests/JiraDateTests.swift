@testable import EvKit
import Foundation
import Testing

/// Jira's timestamps are read with formatters made once, and read exactly
/// as a formatter made for each one read them (#1506): fractional and
/// whole seconds, a UTC mark and offsets with and without a colon, and
/// what is not a date at all.
@Test(arguments: [
    "2026-11-21T20:00:00.123Z",
    "2026-11-21T20:00:00Z",
    "2026-11-21T20:00:00.5+02:00",
    "2026-11-21T20:00:00+02:00",
    "2026-11-21T20:00:00.123-0500",
    "2026-11-21T20:00:00-0500",
    "2026-11-21",
    "not a date",
    "",
])
func sharedFormattersReadJiraDatesAsBefore(_ text: String) {
    #expect(Jira.date(text) == reference(text), "\(text)")
}

/// The reading before #1506: a formatter made for each date.
private func reference(_ text: String) -> Date? {
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    if let date = f.date(from: text) {
        return date
    }
    f.formatOptions = [.withInternetDateTime]
    return f.date(from: text)
}

/// Read from many threads at once, from cold, in both forms: each read
/// gives the date a formatter made for it gives.
@Test func sharedFormattersReadFromManyThreads() async {
    let texts = ["2026-11-21T20:00:00.123Z", "2026-11-21T20:00:00+02:00", "nope"]
    let expected = texts.map(reference)
    await withTaskGroup(of: (Int, Date?).self) { group in
        for n in 0 ..< 600 {
            group.addTask { (n % 3, Jira.date(texts[n % 3])) }
        }
        for await (i, date) in group {
            #expect(date == expected[i])
        }
    }
}

/// Decodes a mixed page of dates both ways and prints the time each took,
/// for the record (`EV_JIRA_DATE_COST=1`); not a pass or fail.
@Test func mixedDateDecodeCost() {
    guard ProcessInfo.processInfo.environment["EV_JIRA_DATE_COST"] != nil else { return }
    let texts = (0 ..< 20000).map {
        $0 % 2 == 0 ? "2026-11-21T20:00:0\($0 % 10).123Z" : "2026-11-21T20:00:0\($0 % 10)Z"
    }
    let clock = ContinuousClock()
    let fresh = clock.measure { for t in texts {
        _ = reference(t)
    } }
    let shared = clock.measure { for t in texts {
        _ = Jira.date(t)
    } }
    print("JIRA_DATE_COST 20000 mixed: per-date \(fresh), shared under lock \(shared)")
}
