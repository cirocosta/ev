@testable import ev
import EvKit
import Testing

/// Where a comment on a chosen line goes (#1543), from the diff's pair:
/// the same guard for the line's menu and for a line chosen by tap.
@MainActor
struct LineAnchorTests {
    private func model(_ server: Server) -> PullChangesModel {
        PullChangesModel(page: { try await server.page($0) }, detail: { try await server.read() })
    }

    /// Every way to comment on a line asks the model where it goes: an
    /// added or unchanged line by its new number, a removed one by its old,
    /// on the pair the diff was read at; a hunk header or a note nowhere.
    @Test func aLinesAnchorIsItsSideAtThePair() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        let model = model(server)
        await model.load()
        let rows = Diff.rows("@@ -3,2 +3,2 @@\n ctx\n-old\n+new\n\\ No newline at end of file")
        let anchors = rows.map { model.anchor(for: $0, path: "a.swift") }
        #expect(anchors.map { $0.map { "\($0.side) \($0.line)" } } == [nil, "RIGHT 3", "LEFT 4", "RIGHT 4", nil])
        #expect(anchors.allSatisfy { $0 == nil || ($0?.commit == "h1" && $0?.base == "b1") })
    }

    /// A line chosen before a refresh moved the head or the base no longer
    /// takes a comment: it would land on another revision's line. A stale
    /// page gives no anchor at all.
    @Test(arguments: [("h2", "b1"), ("h1", "b2")])
    func aChosenLineDoesNotHoldAcrossANewPair(head: String, base: String) async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        let model = model(server)
        await model.load()
        let row = try #require(Diff.rows("@@ -1 +1 @@\n+b").last)
        let anchor = try #require(model.anchor(for: row, path: "a.swift"))
        #expect(model.holds(anchor))

        try server.answer(1, files(["a.swift"], head: head, base: base))
        await model.load()
        #expect(!model.holds(anchor), "a line of the old pair still took a comment")
        #expect(model.anchor(for: row, path: "a.swift")?.commit == head)

        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        await model.load()
        try server.answer(2, files(["b.swift"], head: "h9"))
        await model.more()
        #expect(model.stale && model.anchor(for: row, path: "a.swift") == nil)
        #expect(!model.holds(anchor), "a stale page took a comment")
    }
}
