@testable import EvKit
import Foundation
import Testing

/// A connection that hands over its bytes in the chunks given, then ends,
/// or never ends when `stalls`.
private actor Chunks {
    private var rest: [Data]
    private let stalls: Bool

    init(_ chunks: [Data], stalls: Bool = false) {
        rest = chunks
        self.stalls = stalls
    }

    func next() async -> Data? {
        if !rest.isEmpty {
            return rest.removeFirst()
        }
        if stalls {
            try? await Task.sleep(for: .seconds(3600))
        }
        return nil
    }
}

private func read(_ chunks: [Data], stalls: Bool = false, within limit: Duration = .seconds(5)) async -> Data? {
    let connection = Chunks(chunks, stalls: stalls)
    return await Announcement.line(within: limit) { await connection.next() }
}

/// A server's line is read through its newline however the connection
/// cuts it, even inside a character; a line that never ends is no offer.
@Test func anAnnouncementIsReadThroughItsNewline() async throws {
    let line = Data(#"{"ev":1,"name":"café","address":"http://100.64.0.7:7448","version":"7"}"#.utf8)
    let whole = line + Data([0x0A])
    #expect(await read([whole]) == line)

    // cut inside the two bytes of the é, and again before the newline.
    let cut = try #require(whole.firstIndex(of: 0xC3)) + 1
    let parts = [whole[..<cut], whole[cut ..< whole.count - 1], whole[(whole.count - 1)...]].map { Data($0) }
    let joined = try #require(await read(parts))
    #expect(joined == line)
    #expect(Announcement.offer(line: joined, from: "100.64.0.7")?.name == "café")

    // the connection closed before the line did.
    #expect(await read([line]) == nil)
    #expect(await read([]) == nil)

    // the line stopped coming: given up on at the deadline, not waited for.
    let clock = ContinuousClock()
    let began = clock.now
    #expect(await read([Data(line.prefix(10))], stalls: true, within: .milliseconds(100)) == nil)
    #expect(clock.now - began < .seconds(2))
}

/// The most that is read is the limit and its newline; a byte more is
/// refused without waiting for an end.
@Test func anAnnouncementIsReadUpToItsLimit() async {
    let full = Data(repeating: 0x61, count: Announcement.limit)
    #expect(await read([full, Data([0x0A])]) == full)
    #expect(await read([full + Data([0x61])], stalls: true) == nil)
    #expect(await read([full + Data([0x61, 0x0A])]) == nil)
    // what follows the newline is not part of the line.
    #expect(await read([Data("ab\ncd\n".utf8)]) == Data("ab".utf8))
}

/// A check begun by one presentation of the page reports to that one
/// alone: released after the page closed and opened again, in either
/// order, it adds nothing and leaves the new presentation's own check
/// for the same address in place.
@Test(arguments: [true, false])
func aCheckFromAClosedPageChangesNothing(oldFirst: Bool) throws {
    let url = try #require(URL(string: "http://100.64.0.7:7448"))
    let other = try #require(URL(string: "http://100.64.0.8:7448"))
    var ledger = FinderLedger<String>()
    let a = ledger.start()
    let old = try #require(begin(&ledger, url, a))
    // one check of an address at a time.
    #expect(begin(&ledger, url, a) == nil)

    ledger.stop()
    let b = ledger.start()
    // the old page's state, such as its listener's cancellation, is not this one's.
    #expect(!ledger.isCurrent(a))
    #expect(ledger.isCurrent(b))
    let new = try #require(begin(&ledger, url, b))

    if oldFirst {
        ledger.finish(old, with: "stale")
        #expect(ledger.offers.isEmpty)
        // the new page's marker stands: the address is not checked twice.
        #expect(begin(&ledger, url, b) == nil)
        ledger.finish(new, with: "fresh")
    } else {
        ledger.finish(new, with: "fresh")
        ledger.finish(old, with: "stale")
    }
    #expect(ledger.offers == ["fresh"])
    // offered once: found again, it is not asked again.
    #expect(begin(&ledger, url, b) == nil)
    // and nothing begins for a page that is gone.
    #expect(begin(&ledger, other, a) == nil)
}

/// A check that found nothing frees the address to be asked again; a
/// machine already added is never asked.
@Test func aFailedCheckMayBeTriedAgain() throws {
    let url = try #require(URL(string: "http://100.64.0.7:7448"))
    var ledger = FinderLedger<String>()
    let now = ledger.start()
    let first = try #require(begin(&ledger, url, now))
    ledger.finish(first, with: nil)
    #expect(ledger.offers.isEmpty)
    #expect(begin(&ledger, url, now) != nil)

    ledger.stop()
    ledger.known = [url]
    let next = ledger.start()
    #expect(begin(&ledger, url, next) == nil)
}

/// The expectation macros take no mutating call.
private func begin(_ ledger: inout FinderLedger<String>, _ url: URL, _ generation: Int) -> FinderLedger<String>
    .Ticket?
{
    ledger.begin(url, in: generation)
}

/// A second list of the services on the network asks only for those the
/// first did not have; one that left and came back is asked again.
@Test func onlyNewServicesAreResolved() {
    var seen = Seen<String>()
    let steps: [(Set<String>, Set<String>)] = [
        (["a", "b"], ["a", "b"]), (["a", "b", "c"], ["c"]), (["a", "c"], []), (["a", "b", "c"], ["b"]),
    ]
    for (now, expected) in steps {
        let fresh = seen.fresh(now)
        #expect(fresh == expected)
    }
}
