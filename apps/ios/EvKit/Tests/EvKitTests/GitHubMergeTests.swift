@testable import EvKit
import Foundation
import Testing

private func detail(
    state: String = "open", mergeable: String = #""clean""#, merge: String? = "true",
    methods: String? = #"["rebase","squash"]"#
) throws -> GitHub.Detail {
    let methodsField = methods.map { #""merge_methods":\#($0),"# } ?? ""
    let mergeField = merge.map { #", "merge":\#($0)"# } ?? ""
    return try GitHub.decoder.decode(GitHub.Detail.self, from: Data("""
    {"repository":"o/r","viewer":{"login":"me","permission":"write"},"comments":[],"complete":true,
     \(methodsField)
     "item":{"id":1,"number":7,"kind":"pull","title":"T","state":"\(state)","mergeable_state":\(mergeable),
      "actions":{"comment":true,"edit":true,"close":true,"reopen":false,"approve":true\(mergeField)},
      "head":{"ref":"topic","sha":"abc123"},"base":{"ref":"main","sha":"def456"}}}
    """.utf8))
}

@Test func aMergeNamesTheCommitAndBranchThatWereRead() throws {
    let offer = try #require(try detail(methods: #"["future-method","rebase","squash"]"#).mergeOffer)
    #expect(offer.methods == [.squash, .rebase])
    #expect(offer.standing == .ready)
    let sent = try GitHub.encoder.encode(offer.operation(id: "a", method: .rebase))
    #expect(String(validating: sent, as: UTF8.self) == """
    {"base":"main","commit_id":"abc123","id":"a","kind":"pull.merge","merge_method":"rebase","number":7}
    """)
}

@Test(arguments: [
    ("clean", true, "Ready to merge"), ("has_hooks", true, "Ready to merge"),
    ("unstable", true, "Some checks have not passed"),
    ("dirty", false, "Conflicts with main"), ("behind", false, "Behind main: update the branch first"),
    ("blocked", false, "Reviews or checks required by the branch are missing"),
])
func mergingFollowsGitHubsWord(state: String, possible: Bool, text: String) throws {
    let offer = try #require(try detail(mergeable: "\"\(state)\"").mergeOffer)
    #expect(offer.possible == possible)
    #expect(offer.standing.text == text)
}

/// GitHub computes it after a push; it checks again with the merge.
@Test(arguments: ["\"unknown\"", "null"])
func anUnknownStandingLeavesTheAnswerToGitHub(state: String) throws {
    let offer = try #require(try detail(mergeable: state).mergeOffer)
    #expect(offer.possible)
    #expect(offer.standing.text == nil)
}

@Test func nothingIsOfferedThatCannotBeMerged() throws {
    #expect(try detail(state: "draft").mergeOffer == nil)
    #expect(try detail(state: "merged").mergeOffer == nil)
    #expect(try detail(merge: "false").mergeOffer == nil)
    #expect(try detail(merge: nil).mergeOffer == nil)
    #expect(try detail(methods: "[]").mergeOffer == nil)
    #expect(try detail(methods: nil).mergeOffer == nil)
}
