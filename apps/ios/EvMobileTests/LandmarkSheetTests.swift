@testable import ev
import EvKit
import Foundation
import Testing

/// A long session's rows: `count` sent messages, each a long pasted
/// prompt, between answers.
private func feed(_ count: Int, prompt: Int = 4096) throws -> [FeedLine] {
    let text = "Look at this\n" + String(repeating: "pasted log line\n", count: prompt / 16)
    let input = try JSONDecoder().decode(
        Input.self,
        from: JSONSerialization.data(withJSONObject: ["id": "u", "text": text])
    )
    return (0 ..< count).map { n in
        let kind: FeedItem.Kind = n
            .isMultiple(of: 2) ? .user(UserItem(input: input, state: .delivered)) : .assistant("ok")
        return FeedLine(
            id: "r\(n)",
            gap: 0,
            content: .item(FeedItem(id: "r\(n)", seq: UInt64(n), time: "", kind: kind))
        )
    }
}

/// Holds each preparation until released.
private final class Held: @unchecked Sendable {
    private let lock = NSLock()
    private var waiting: [CheckedContinuation<Void, Never>] = []

    func wait() async {
        await withCheckedContinuation { c in lock.withLock { waiting.append(c) } }
    }

    var isWaiting: Bool {
        lock.withLock { !waiting.isEmpty }
    }

    func releaseFirst() {
        let c = lock.withLock { waiting.isEmpty ? nil : waiting.removeFirst() }
        c?.resume()
    }
}

/// What a scan found, set from the worker.
private final class Scanned: @unchecked Sendable {
    private let lock = NSLock()
    private var found: Int?

    func set(_ count: Int) {
        lock.withLock { found = count }
    }

    var value: Int? {
        lock.withLock { found }
    }
}

/// The landmarks sheet (#1423 review): the rows are handed to a worker
/// on demand, and only the open request that asked adopts its result.
@MainActor
struct LandmarkSheetTests {
    @Test func aSheetClosedBeforeItsLandmarksAreReadAdoptsNothing() async throws {
        let held = Held()
        let sheet = LandmarkSheet { lines in
            await held.wait()
            return await LandmarkSheet.prepared(lines)
        }
        try sheet.open(feed(10))
        #expect(sheet.shown && sheet.marks == nil)
        for _ in 0 ..< 200 where !held.isWaiting {
            await Task.yield()
        }
        sheet.close()
        held.releaseFirst()
        for _ in 0 ..< 100 {
            await Task.yield()
        }
        #expect(!sheet.shown && sheet.marks == nil, "a closed sheet adopted a late result")
    }

    @Test func onlyTheNewestOpenAdopts() async throws {
        let held = Held()
        let scannedA = Scanned()
        let sheet = LandmarkSheet { lines in
            if lines.count == 10 {
                await held.wait()
                // session A's real scan, after it was cancelled
                let found = await LandmarkSheet.prepared(lines)
                scannedA.set(found.count)
                return found
            }
            return await LandmarkSheet.prepared(lines)
        }
        try sheet.open(feed(10)) // session A, held
        for _ in 0 ..< 200 where !held.isWaiting {
            await Task.yield()
        }
        sheet.close()
        try sheet.open(feed(4)) // session B
        for _ in 0 ..< 200 where sheet.marks == nil {
            await Task.yield()
        }
        #expect(sheet.marks?.count == 2)
        held.releaseFirst()
        for _ in 0 ..< 200 where scannedA.value == nil {
            await Task.yield()
        }
        #expect(scannedA.value == 0, "a cancelled scan read the old session's rows")
        #expect(sheet.marks?.count == 2, "the older session's landmarks replaced the newer")
    }

    /// 10,000 rows with 4 KiB pasted prompts: opening the sheet does no
    /// row work on the main actor; the worker reads them once.
    @Test func openingALongSessionsSheetLeavesTheMainActorFree() async throws {
        let lines = try feed(10000)
        let sheet = LandmarkSheet()
        let clock = ContinuousClock()
        let opened = clock.measure { sheet.open(lines) }
        let started = clock.now
        while sheet.marks == nil, clock.now - started < .seconds(10) {
            try await Task.sleep(for: .milliseconds(1))
        }
        let ready = clock.now - started
        print("LANDMARKS 10k rows: open on main \(opened), first readable \(ready)")
        #expect(sheet.marks?.count == 5000)
        #expect(opened < .milliseconds(5), "row work on the main actor: \(opened)")
    }
}
