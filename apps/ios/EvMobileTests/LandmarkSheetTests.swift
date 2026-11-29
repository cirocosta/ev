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

/// A one-shot milestone a test awaits with a timeout; opening it before
/// anyone waits is kept, so no order is assumed.
private final class Latch<Value: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value?
    private var waiting: [CheckedContinuation<Value, Never>] = []

    func open(_ value: Value) {
        let resumed = lock.withLock {
            self.value = value
            defer { waiting.removeAll() }
            return waiting
        }
        for c in resumed {
            c.resume(returning: value)
        }
    }

    /// The value once open; nil if `seconds` pass first.
    func wait(seconds: Double = 5) async -> Value? {
        await withTaskGroup(of: Value?.self) { group in
            group.addTask {
                let value: Value = await withCheckedContinuation { (c: CheckedContinuation<Value, Never>) in
                    let now: Value? = self.lock.withLock {
                        if let value = self.value {
                            return value
                        }
                        self.waiting.append(c)
                        return nil
                    }
                    if let now {
                        c.resume(returning: now)
                    }
                }
                return value
            }
            group.addTask {
                try? await Task.sleep(for: .seconds(seconds))
                return nil
            }
            let first = await group.next().flatMap(\.self)
            group.cancelAll()
            return first
        }
    }
}

/// Holds one preparation until released; a release that comes first is
/// kept.
private final class Held: @unchecked Sendable {
    private let reached = Latch<Void>()
    private let released = Latch<Void>()

    /// Called by the preparation: says it got here, then waits.
    func hold() async {
        reached.open(())
        _ = await released.wait(seconds: 30)
    }

    func waitReached() async -> Bool {
        await reached.wait() != nil
    }

    func release() {
        released.open(())
    }
}

/// Waits up to `seconds` for `done`, checking on the main actor.
@MainActor
private func eventually(seconds: Double = 5, _ done: () -> Bool) async -> Bool {
    let clock = ContinuousClock()
    let end = clock.now + .seconds(seconds)
    while !done() {
        if clock.now >= end {
            return false
        }
        try? await Task.sleep(for: .milliseconds(1))
    }
    return true
}

/// The landmarks sheet (#1423 review): the rows are handed to a worker
/// on demand, and only the open request that asked adopts its result.
@MainActor
struct LandmarkSheetTests {
    @Test func aSheetClosedBeforeItsLandmarksAreReadAdoptsNothing() async throws {
        let held = Held()
        let finished = Latch<Int>()
        let sheet = LandmarkSheet { lines in
            await held.hold()
            let found = await LandmarkSheet.prepared(lines)
            finished.open(found.count)
            return found
        }
        try sheet.open(feed(10))
        #expect(sheet.shown && sheet.marks == nil)
        #expect(await held.waitReached(), "the preparation reached its hold")
        sheet.close()
        held.release()
        #expect(await finished.wait() != nil, "the preparation finished")
        #expect(!sheet.shown && sheet.marks == nil, "a closed sheet adopted a late result")
    }

    @Test func onlyTheNewestOpenAdopts() async throws {
        let held = Held()
        let scannedA = Latch<Int>()
        let sheet = LandmarkSheet { lines in
            if lines.count == 10 {
                await held.hold()
                // session A's real scan, after it was cancelled
                let found = await LandmarkSheet.prepared(lines)
                scannedA.open(found.count)
                return found
            }
            return await LandmarkSheet.prepared(lines)
        }
        try sheet.open(feed(10)) // session A, held
        #expect(await held.waitReached(), "A reached its hold")
        sheet.close()
        try sheet.open(feed(4)) // session B
        #expect(await eventually { sheet.marks != nil }, "B was published")
        #expect(sheet.marks?.count == 2)
        held.release()
        #expect(await scannedA.wait() == 0, "a cancelled scan read the old session's rows")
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
