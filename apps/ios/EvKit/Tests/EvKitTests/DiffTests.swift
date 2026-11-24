@testable import EvKit
import Testing

struct DiffTests {
    private let patch = """
    @@ -10,4 +10,5 @@ struct JobPage: View {
         @State private var log = GitHub.LogModel()
    -    @State private var attempt: Int
    +    @State private var attempt: Int = 1
    +    @State private var whole = false
         init() {}
    \\ No newline at end of file

    """

    @Test func rowsCarryTheirKindAndBothNumbers() {
        let rows = Diff.rows(patch)
        #expect(rows.map(\.kind) == [.hunk, .context, .removed, .added, .added, .context, .note])
        #expect(rows[1].old == 10 && rows[1].new == 10)
        #expect(rows[2].old == 11 && rows[2].new == nil && rows[2].text == "    @State private var attempt: Int")
        #expect(rows[3].old == nil && rows[3].new == 11)
        #expect(rows[4].new == 12)
        #expect(rows[5].old == 12 && rows[5].new == 13)
        #expect(rows.map(\.id) == Array(0 ..< rows.count))
    }

    @Test func aSecondHunkRestartsTheNumbers() {
        let rows = Diff.rows("@@ -1,1 +1,1 @@\n-a\n+b\n@@ -40,2 +41,2 @@ fn f()\n x\n")
        #expect(rows[3].kind == .hunk && rows[3].text.hasSuffix("fn f()"))
        #expect(rows[4].old == 40 && rows[4].new == 41)
    }

    @Test func aHeaderWithoutCountsStillPlacesLines() {
        let rows = Diff.rows("@@ -7 +7 @@\n-x\n+y")
        #expect(rows[1].old == 7 && rows[2].new == 7)
    }
}
