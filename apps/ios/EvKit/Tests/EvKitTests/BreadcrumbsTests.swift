import EvKit
import Testing

/// Notes without end keep a bounded few, the newest, and still count all.
@Test func breadcrumbsKeepABoundedFew() {
    var crumbs = Breadcrumbs(limit: 8)
    for i in 1 ... 1000 {
        crumbs.note("step \(i)")
    }
    #expect(crumbs.total == 1000)
    let kept = crumbs.last(100)
    #expect(kept.count <= 8)
    #expect(kept.last == "#1000 step 1000")
    #expect(crumbs.last(2) == ["#999 step 999", "#1000 step 1000"])
    #expect(Breadcrumbs.report("NOTED: x", lines: crumbs.last(1), total: crumbs.total)
        == "NOTED: x\nLAST NOTES (1000 in all):\n#1000 step 1000\n\n")
}
