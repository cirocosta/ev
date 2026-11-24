@testable import ev
import Foundation
import Testing

/// A feed's clock is read in the person's language, hour cycle and time
/// zone: when one changes, the kept clocks go, and the next row reads it
/// afresh instead of in the old setting (#1294).
@MainActor @Test func aChangeOfLocaleForgetsTheKeptClocks() throws {
    let time = "2026-11-24T15:12:00Z"
    _ = try #require(FeedLine.stamp(nil, at: time))
    #expect(FeedLine.clocks.object(forKey: time as NSString) != nil)
    NotificationCenter.default.post(name: NSLocale.currentLocaleDidChangeNotification, object: nil)
    #expect(FeedLine.clocks.object(forKey: time as NSString) == nil)

    _ = FeedLine.stamp(nil, at: time)
    #expect(FeedLine.clocks.object(forKey: time as NSString) != nil)
    NotificationCenter.default.post(name: .NSSystemTimeZoneDidChange, object: nil)
    #expect(FeedLine.clocks.object(forKey: time as NSString) == nil)
}
