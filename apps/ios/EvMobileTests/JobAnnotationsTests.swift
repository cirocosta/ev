@testable import ev
import EvKit
import Foundation
import Testing

@MainActor
private final class HeldJobDetail {
    private var reply: CheckedContinuation<GitHub.JobDetail, Never>?
    private var arrival: CheckedContinuation<Void, Never>?

    func fetch() async -> GitHub.JobDetail {
        await withCheckedContinuation {
            reply = $0
            arrival?.resume()
            arrival = nil
        }
    }

    func waitUntilHeld() async {
        if reply == nil {
            await withCheckedContinuation { arrival = $0 }
        }
    }

    func release(_ detail: GitHub.JobDetail) {
        reply?.resume(returning: detail)
        reply = nil
    }
}

@MainActor
struct JobAnnotationsTests {
    private func key(_ attempt: Int) -> GitHub.JobKey {
        GitHub.JobKey(
            server: URL(string: "http://127.0.0.1:7448")!, repository: GitHub.Repository(owner: "o", name: "r"),
            headSha: "h1", runId: 9, attempt: attempt, jobId: 500 + attempt
        )
    }

    private func detail(_ key: GitHub.JobKey, _ message: String) throws -> GitHub.JobDetail {
        let data = Data("""
        {"job":{"id":\(key.jobId),"runId":9,"attempt":\(key.attempt),"name":"lint",
        "status":"completed","outcome":"failed","steps":[]},"annotations":[{"message":"\(message)"}]}
        """.utf8)
        return try JSONDecoder().decode(GitHub.JobDetail.self, from: data)
    }

    @Test func lateAnnotationsCannotOverwriteAReselectedAttempt() async throws {
        let a = key(1)
        let b = key(2)
        let oldA = try detail(a, "old A")
        let newA = try detail(a, "new A")
        let notesB = try detail(b, "B")
        var selected = a
        let annotations = JobAnnotations()
        let held = HeldJobDetail()
        let old = Task {
            await annotations.load(
                for: a, currentKey: { selected }, fetch: { _ in await held.fetch() }, alongside: {}
            )
        }
        await held.waitUntilHeld()

        selected = b
        annotations.clear()
        await annotations.load(for: b, currentKey: { selected }, fetch: { _ in notesB }, alongside: {})
        #expect(annotations.value.map(\.message) == ["B"])

        selected = a
        annotations.clear()
        await annotations.load(for: a, currentKey: { selected }, fetch: { _ in newA }, alongside: {})
        #expect(annotations.value.map(\.message) == ["new A"])

        held.release(oldA)
        await old.value
        #expect(annotations.value.map(\.message) == ["new A"])
    }

    @Test func pagingDoesNotInvalidatePendingAnnotations() async throws {
        let a = key(1)
        let notes = try detail(a, "A")
        let annotations = JobAnnotations()
        var log = GitHub.LogModel()
        let first = log.select(a)
        log.apply(first, .success(GitHub.Log(
            job: notes.job, state: "readable",
            segment: GitHub.Segment(offset: 3, end: 6, total: 6, errorOffset: nil, text: "abc")
        )))
        let held = HeldJobDetail()
        let pending = Task {
            await annotations.load(
                for: a, currentKey: { a }, fetch: { _ in await held.fetch() }, alongside: {}
            )
        }
        await held.waitUntilHeld()

        if let earlier = log.page(3, earlier: true) {
            #expect(earlier.generation != first.generation)
            #expect(earlier.before == 3)
        } else {
            Issue.record("expected a page request for the selected attempt")
        }
        held.release(notes)
        await pending.value
        #expect(annotations.value.map(\.message) == ["A"])
    }
}
