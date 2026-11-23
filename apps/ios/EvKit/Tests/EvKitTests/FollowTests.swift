@testable import EvKit
import Foundation
import os
import Testing

private let live = #"{"type":"live","live":{}}"#

private func record(_ seq: UInt64) -> String {
    #"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"t\#(seq)"}}"#
}

/// A server or proxy that answers 200 and closes at once, again and
/// again, is waited on longer each time, to the cap; a stream that
/// catches up makes the next interruption a short one again (#1416).
@Test func anEmptyStreamDoesNotResetTheWait() async {
    let waits = OSAllocatedUnfairLock(initialState: [ClosedRange<Double>]())
    // six empty answers, then a stream that catches up and ends, then
    // empty answers again.
    let client = ServerStub.client(pause: { range in
        waits.withLock { $0.append(range) }
        await Task.yield()
    }, script: { n, _ in
        n == 6 ? .lines([record(1), live]) : ServerStub.Answer()
    })
    var connected = 0
    for await element in client.follow("s") {
        if case .connected = element {
            connected += 1
        }
        if waits.withLock(\.count) >= 9 {
            break
        }
    }
    let seen = waits.withLock { Array($0.prefix(9)) }
    #expect(seen == [
        0.2 ... 0.4, 0.4 ... 0.8, 0.8 ... 1.6, 1.6 ... 3.2, 2.5 ... 5, 2.5 ... 5,
        // the stream caught up, and was then lost.
        0.2 ... 0.4, 0.4 ... 0.8, 0.8 ... 1.6,
    ])
    // each open stream is still announced, for whoever shows the state.
    #expect(connected >= 9)
}
