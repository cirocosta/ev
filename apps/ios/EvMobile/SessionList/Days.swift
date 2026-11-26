import EvKit
import Foundation

/// The days the sessions at rest are sectioned by, as Mail and Messages
/// date what is behind you. The calendar is asked for them once, for the
/// moment the list is drawn; each row is then placed by comparing its
/// time with them, not by asking the calendar again for every row.
struct Days {
    /// When yesterday, today, and tomorrow begin.
    let yesterday: Date
    let today: Date
    let tomorrow: Date

    /// The rows of each day's section, in the order they came.
    struct Sections {
        var today: [SessionInfo] = []
        var yesterday: [SessionInfo] = []
        var earlier: [SessionInfo] = []
    }

    init(now: Date = .now, calendar: Calendar = .current) {
        self.init(now: now) { calendar.dateInterval(of: .day, for: $0) }
    }

    /// `day` is the day a moment falls in. Its start and end, rather than
    /// a day's length, keep a day of 23 or 25 hours, or one with no
    /// midnight, whole.
    init(now: Date, day: (Date) -> DateInterval?) {
        let current = day(now) ?? DateInterval(start: now, duration: 0)
        today = current.start
        tomorrow = current.end
        yesterday = day(today.addingTimeInterval(-1))?.start ?? today
    }

    /// How many sessions at rest ended a turn well today, for "Finished Today".
    func finishedRestingToday(_ rows: [SessionInfo]) -> Int {
        let day = today ..< tomorrow
        return rows.count { !$0.needsAttention && !$0.isAtWork && $0.finished(within: day) }
    }

    /// A session with no time is earlier; one dated after today, as by a
    /// server whose clock is ahead of this one, is in no section.
    func sections(of rows: [SessionInfo]) -> Sections {
        var sections = Sections()
        for row in rows {
            let time = row.updatedDate ?? .distantPast
            if time >= tomorrow {
                continue
            } else if time >= today {
                sections.today.append(row)
            } else if time >= yesterday {
                sections.yesterday.append(row)
            } else {
                sections.earlier.append(row)
            }
        }
        return sections
    }
}
