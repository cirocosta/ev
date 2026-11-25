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

/// Read from many threads at once, the shared formatters give each one
/// the same date.
@Test func sharedFormattersReadFromManyThreads() async {
    let expected = Jira.date("2026-11-21T20:00:00.123Z")
    #expect(expected != nil)
    await withTaskGroup(of: Date?.self) { group in
        for _ in 0 ..< 200 {
            group.addTask { Jira.date("2026-11-21T20:00:00.123Z") }
        }
        for await date in group {
            #expect(date == expected)
        }
    }
}
