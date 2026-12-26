@testable import ev
@testable import EvKit
import Foundation
import Testing

private let now = Date(timeIntervalSince1970: 1_800_000_000)

private func schedule(_ fields: String) throws -> Schedule {
    try JSONDecoder().decode(Schedule.self, from: Data(#"{"id":"s",\#(fields)}"#.utf8))
}

@Test(arguments: [
    (#""kind":"timer","state":"active","next_run":1800000600"#, "Once at"),
    (#""kind":"timer","state":"active","next_run":1799999900,"put_off":{"at":1,"reason":"busy"}"#, "Due since"),
    (#""kind":"timer","state":"done""#, "Timer, done"),
    (#""kind":"timer","state":"expired","expires":1799999900"#, "Did not run before"),
    (
        #""state":"active","next_run":1800000600,"interval":{"interval":600,"revision":1,"paused":false}"#,
        "Every 10 minutes until"
    ),
    (
        #""state":"paused","interval":{"interval":60,"revision":1,"paused":true}"#,
        "Every minute until"
    ),
    (#""kind":"ticker","state":"cancelled","error":"its session was archived""#, "Ended: its session was archived"),
])
func aScheduleSaysWhenItRuns(fields: String, words: String) throws {
    let said = try schedule(fields).when(now: now)
    #expect(said.hasPrefix(words), "\(said)")
}

@Test(arguments: [
    (#"{"delivery":"delivered","outcome":{"status":"done","seq":3}}"#, "finished"),
    (#"{"delivery":"delivered","outcome":{"status":"failed","seq":3}}"#, "failed"),
    (#"{"delivery":"delivered","needs_attention":true}"#, "waits for you"),
    (#"{"delivery":"queued"}"#, "is in progress"),
])
func aScheduleSaysWhatCameOfItsLastRun(observation: String, words: String) throws {
    let run = #"""
    "history":[{"run":{"occurrence":{"due":1799999400},"revision":1,"input_id":"i","session":"c",
    "incarnation":"d","admission":{"seq":1}},"observation":\#(observation)}]
    """#
    let last = try #require(try schedule(#""state":"active","# + run).lastRun(now: now))
    #expect(last.text.hasSuffix(words), "\(last.text)")
    #expect(last.failed == (words == "failed"))
}

@Test func whatStillRunsIsListedFirst() throws {
    let rows = try [
        schedule(#""kind":"timer","state":"done","expires":5"#),
        schedule(#""kind":"timer","state":"active","next_run":20"#),
        schedule(#""kind":"timer","state":"cancelled","expires":9"#),
        schedule(#""state":"active","next_run":10"#),
    ]
    #expect(rows.nextFirst.map { $0.nextRun ?? $0.expires } == [10, 20, 9, 5])
}

/// A timer has one run: there is nothing to pause.
@MainActor @Test func aTimerCanOnlyBeCancelled() throws {
    let interval = #""interval":{"interval":0,"revision":1,"paused":false}"#
    #expect(try SessionSchedules.Action
        .available(for: schedule(#""kind":"timer","state":"active","# + interval)) == [.cancel])
    #expect(try SessionSchedules.Action
        .available(for: schedule(#""kind":"timer","state":"done","# + interval)) == [.delete])
}
