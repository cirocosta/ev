@testable import EvKit
import Foundation
import Testing

private func link(_ address: String) -> GitHub.ItemLink? {
    URL(string: address).flatMap(GitHub.ItemLink.init)
}

@Test func itemLinkReadsRepositoryAndNumberFromTheAddress() throws {
    let issue = try #require(link("https://github.com/cirocosta/ev/issues/1773"))
    #expect(issue.repository == GitHub.Repository(owner: "cirocosta", name: "ev"))
    #expect(issue.kind == .issue)
    #expect(issue.number == 1773)

    let pull = try #require(link("https://www.github.com/apple/swift-format/pull/12/files?w=1#diff-1"))
    #expect(pull.repository.fullName == "apple/swift-format")
    #expect(pull.kind == .pull)
    #expect(pull.number == 12)

    let comment = try #require(link("https://github.com/o/r.git-x/issues/3#issuecomment-9"))
    #expect(comment.repository.name == "r.git-x")
    #expect(comment.number == 3)
}

@Test func itemLinkLeavesOtherAddressesAlone() {
    for address in [
        "http://github.com/o/r/issues/1",
        "https://gist.github.com/o/r/issues/1",
        "https://github.com:8443/o/r/issues/1",
        "https://user@github.com/o/r/issues/1",
        "https://github.com/o/r",
        "https://github.com/o/r/issues",
        "https://github.com/o/r/issues/new",
        "https://github.com/o/r/issues/0",
        "https://github.com/o/r/discussions/4",
        "https://github.com/o/r/blob/main/issues/4",
        "https://github.com/../r/issues/4",
        "https://example.com/o/r/issues/4",
        "mailto:someone@github.com",
    ] {
        #expect(link(address) == nil, "\(address)")
    }
}
