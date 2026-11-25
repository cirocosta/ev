@testable import ev
import EvKit
import Foundation
import Testing

/// Counts the segments made ready, and can hold one until the test lets
/// it go.
@MainActor
private final class Formatter {
    private(set) var made: [String] = []
    var holds = false
    private var held: CheckedContinuation<Void, Never>?

    func make(_ text: String) async -> LogLines {
        made.append(text)
        if holds {
            holds = false
            await withCheckedContinuation { held = $0 }
        }
        return LogLines(text)
    }

    func release() {
        held?.resume()
        held = nil
    }

    var waiting: Bool {
        held != nil
    }
}

/// The Actions log while a page loads (#1506): the segment on screen
/// stays shown and is not made ready again; the new one is made ready
/// once it is accepted; a segment overtaken while it was made ready is
/// never shown.
@MainActor
struct LogPreparerTests {
    private let key = GitHub.JobKey(
        server: URL(string: "http://127.0.0.1:7448")!, repository: GitHub.Repository(owner: "o", name: "r"),
        headSha: "h1", runId: 9, attempt: 1, jobId: 501
    )

    private func log(_ text: String, offset: Int = 0) -> GitHub.Log {
        GitHub.Log(
            job: GitHub.Job(id: 501, runId: 9, attempt: 1, name: "lint", status: "completed", conclusion: "failure"),
            state: "readable",
            segment: GitHub.Segment(
                offset: offset, end: offset + text.utf8.count, total: 4096, errorOffset: nil, text: text
            )
        )
    }

    private func preparer(_ formatter: Formatter) -> LogPreparer {
        LogPreparer { [formatter] text in await formatter.make(text) }
    }

    @Test func aPageStillLoadingKeepsTheTextShown() async {
        let formatter = Formatter()
        let preparer = preparer(formatter)
        var model = GitHub.LogModel()
        model.apply(model.select(key), .success(log("first page")))
        await preparer.prepare(model)
        #expect(preparer.lines(for: model) != nil)

        // Later lines asked for: the request is out, the old text stays.
        let later = model.page(2048)
        await preparer.prepare(model)
        #expect(preparer.lines(for: model) != nil, "no spinner while the page loads")
        #expect(formatter.made == ["first page"], "the same segment is not made ready again")

        // the page arrives: made ready once.
        if let later {
            model.apply(later, .success(log("second page", offset: 2048)))
        }
        await preparer.prepare(model)
        await preparer.prepare(model)
        #expect(formatter.made == ["first page", "second page"])
        #expect(preparer.lines(for: model).map { String($0.whole.characters) } == "second page\n")
    }

    @Test func anOvertakenSegmentIsNotShown() async {
        let formatter = Formatter()
        let preparer = preparer(formatter)
        var model = GitHub.LogModel()
        model.apply(model.select(key), .success(log("old")))
        formatter.holds = true
        let slow = Task { [model] in await preparer.prepare(model) }
        while !formatter.waiting {
            await Task.yield()
        }
        // a newer segment is accepted and made ready first.
        if let next = model.page(1024) {
            model.apply(next, .success(log("new", offset: 1024)))
        }
        await preparer.prepare(model)
        formatter.release()
        await slow.value
        #expect(preparer.lines(for: model).map { String($0.whole.characters) } == "new\n")
        #expect(formatter.made == ["old", "new"])
    }

    /// A ready, B held while it is made ready, the page goes back to A:
    /// when B is done it is not shown, and A keeps its text.
    @Test func goingBackLeavesALateSegmentUnshown() async {
        let formatter = Formatter()
        let preparer = preparer(formatter)
        var model = GitHub.LogModel()
        model.apply(model.select(key), .success(log("page A")))
        await preparer.prepare(model)
        formatter.holds = true
        if let toB = model.page(2048) {
            model.apply(toB, .success(log("page B", offset: 2048)))
        }
        let slow = Task { [model] in await preparer.prepare(model) }
        while !formatter.waiting {
            await Task.yield()
        }
        if let backToA = model.page(0) {
            model.apply(backToA, .success(log("page A")))
        }
        await preparer.prepare(model)
        formatter.release()
        await slow.value
        #expect(preparer.lines(for: model).map { String($0.whole.characters) } == "page A\n")
    }

    /// Two answers with the same bounds and different text, as a log that
    /// grew in place: the second is made ready and shown, not the first.
    @Test func anAnswerAlikeInBoundsIsMadeReadyAgain() async {
        let formatter = Formatter()
        let preparer = preparer(formatter)
        var model = GitHub.LogModel()
        model.apply(model.select(key), .success(log("abc")))
        await preparer.prepare(model)
        if let again = model.page(0) {
            model.apply(again, .success(log("xyz")))
        }
        await preparer.prepare(model)
        #expect(formatter.made == ["abc", "xyz"])
        #expect(preparer.lines(for: model).map { String($0.whole.characters) } == "xyz\n")
    }
}
