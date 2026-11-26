@testable import ev
import EvKit
import Foundation
import Testing

private func calendar(_ zone: String) throws -> Calendar {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = try #require(TimeZone(identifier: zone))
    return calendar
}

private func at(_ time: String) throws -> Date {
    try #require(EvTime.parse(time))
}

/// Sessions at rest, one an hour from `from` for `hours`, one with no
/// time, and one dated after today.
private func rows(from: Date, hours: Int, future: Date) throws -> [SessionInfo] {
    let times = (0 ..< hours).map { from.addingTimeInterval(Double($0) * 3600) } + [future]
    let dated = try times.enumerated().map { i, time in
        let json = #"{"id":"r\#(i)","status":"idle","updated":"\#(time.ISO8601Format())"}"#
        return try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
    }
    return try dated + [JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"none","status":"idle"}"#.utf8))]
}

/// The sections as the list made them before, asking the calendar for
/// each row in each of three passes, with `isDateInYesterday` spelled
/// out for a moment other than the real now.
private func reference(_ rows: [SessionInfo], now: Date, in calendar: Calendar) -> [[String]] {
    let day = { (s: SessionInfo) in s.updatedDate.map(calendar.startOfDay) ?? .distantPast }
    let today = calendar.startOfDay(for: now)
    let before = calendar.date(byAdding: .day, value: -1, to: now) ?? now
    let yesterday = { (d: Date) in calendar.isDate(d, inSameDayAs: before) }
    return [
        rows.filter { day($0) == today },
        rows.filter { yesterday(day($0)) },
        rows.filter { day($0) < today && !yesterday(day($0)) },
    ].map { $0.map(\.id) }
}

private func ids(_ sections: Days.Sections) -> [[String]] {
    [sections.today, sections.yesterday, sections.earlier].map { $0.map(\.id) }
}

/// The calendar is asked twice for the days, however many rows there
/// are, where the list asked it several times for every row; the
/// sections are the ones it made, a row with no time among the earlier
/// and one dated after today in none.
@Test
func theCalendarIsAskedForTheDaysOnceNotForEachRow() throws {
    let calendar = try calendar("Europe/Lisbon")
    let now = try at("2026-11-23T15:00:00Z")
    let list = try rows(from: at("2026-11-18T00:30:00Z"), hours: 24 * 6, future: at("2026-11-25T09:00:00Z"))
    var asked = 0
    let days = Days(now: now) { moment in
        asked += 1
        return calendar.dateInterval(of: .day, for: moment)
    }
    let sections = days.sections(of: list + list + list)
    #expect(asked == 2)
    #expect(ids(days.sections(of: list)) == reference(list, now: now, in: calendar))
    #expect(sections.earlier.contains { $0.id == "none" })
    let shown = sections.today.count + sections.yesterday.count + sections.earlier.count
    #expect(shown == 3 * (list.count - 1), "only the row dated after today is in no section")
}

/// "Finished Today" is counted from the same two questions to the
/// calendar as the sections, however many rows: a turn that ended well
/// between the start of today and of tomorrow, as the calendar says.
@Test
func finishedTodayAsksTheCalendarOnlyForTheDays() throws {
    let calendar = try calendar("Europe/Lisbon")
    let now = try at("2026-11-23T15:00:00Z")
    let start = try at("2026-11-22T00:30:00Z")
    // an hour apart over yesterday, today and tomorrow; every fifth failed.
    let states = ["idle", "running", "approval", "idle", "provisioning", "question"]
    let list = try (0 ..< 72).map { i in
        let end = start.addingTimeInterval(Double(i) * 3600).ISO8601Format()
        let outcome = i.isMultiple(of: 5) ? "error" : "done"
        let state = states[i % states.count]
        let json = #"{"id":"f\#(i)","status":"\#(state)","ended":{"status":"\#(outcome)","time":"\#(end)"}}"#
        return try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
    }
    var asked = 0
    let days = Days(now: now) { moment in
        asked += 1
        return calendar.dateInterval(of: .day, for: moment)
    }
    let finished = days.finishedRestingToday(list + list + list)
    #expect(asked == 2)
    let reference = list.count { s in
        guard s.status == "idle", let ended = s.ended, ended.status == "done",
              let date = ended.date else { return false }
        return calendar.isDate(date, inSameDayAs: now)
    }
    #expect(reference > 0 && reference < list.count)
    #expect(finished == 3 * reference)
}

/// A day of 23 hours, of 25, and one whose midnight does not exist are
/// each one whole day: a row is in the section of the day it falls in.
@Test(arguments: [
    // spring forward: yesterday was 23 hours long.
    ("America/New_York", "2026-03-09T15:00:00Z"),
    // fall back: yesterday was 25 hours long.
    ("America/New_York", "2026-11-02T15:00:00Z"),
    // the clocks went from 23:59:59 to 01:00 on 4 November 2018: that
    // day began at one in the morning.
    ("America/Sao_Paulo", "2018-11-05T15:00:00Z"),
    ("America/Sao_Paulo", "2018-11-04T15:00:00Z"),
])
func aDayOfAnotherLengthIsStillOneDay(zone: String, now: String) throws {
    let calendar = try calendar(zone)
    let now = try at(now)
    let list = try rows(
        from: now.addingTimeInterval(-4 * 86400),
        hours: 4 * 24,
        future: now.addingTimeInterval(86400 * 2)
    )
    let days = Days(now: now, calendar: calendar)
    #expect(ids(days.sections(of: list)) == reference(list, now: now, in: calendar))
    #expect(days.today == calendar.startOfDay(for: now))
    #expect(!days.sections(of: list).yesterday.isEmpty)
}

/// A list left open across midnight: worked out again after it, a row of
/// what was today is yesterday's, and yesterday's are earlier.
@Test
func theSectionsMoveOnAtMidnight() throws {
    let calendar = try calendar("Europe/Berlin")
    let list = try rows(from: at("2026-11-21T23:30:00Z"), hours: 48, future: at("2026-11-30T00:00:00Z"))
    // 23:59:59 and 00:00:01 in Berlin, an hour ahead of UTC in November.
    let before = try Days(now: at("2026-11-23T22:59:59Z"), calendar: calendar).sections(of: list)
    let after = try Days(now: at("2026-11-23T23:00:01Z"), calendar: calendar).sections(of: list)
    #expect(after.yesterday.map(\.id) == before.today.map(\.id))
    #expect(after.earlier.map(\.id) == before.yesterday.map(\.id) + before.earlier.map(\.id))
    #expect(after.today.isEmpty && !before.today.isEmpty)
}
