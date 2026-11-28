@testable import ev
import EvKit
import Testing

private let main = EvClient.Repository(url: "https://github.com/o/r", branch: "main")
private let next = EvClient.Repository(url: "https://github.com/o/r", branch: "next")
private let pull = EvClient.Repository(pullRequest: "https://github.com/o/r/pull/7")

/// The sheet edits a copy: a pull request selected for this session is
/// removable though no recent lists it, and nothing reaches the page
/// until Done (#1682).
@Test func aStagedRemovalLeavesTheSelectionUntilDone() {
    let selected = [main, next, pull]
    var stage = RepositoryStage(selected)
    stage.remove(pull)
    // cancel: the page keeps what it had.
    #expect(selected == [main, next, pull])
    // done: the page takes the stage.
    #expect(stage.selected == [main, next])
    #expect(!stage.contains(pull))
}

@Test func aLonePullRequestRemovedLeavesAFolder() {
    var stage = RepositoryStage([pull])
    stage.remove(pull)
    #expect(stage.selected.isEmpty)
    // the page goes back to a folder of its own.
    let place: Workplace = stage.selected.isEmpty ? .ownFolder : .repositories(stage.selected)
    #expect(place == .ownFolder)
    #expect(place.repositoryTitle == "Repository")
}

@Test func recentsToggleByIdentityAndSearch() {
    var stage = RepositoryStage([])
    let alias = EvClient.Repository(url: "https://github.com/o/r/", branch: "main")
    stage.toggle(main)
    #expect(stage.contains(alias))
    stage.toggle(alias)
    #expect(stage.selected.isEmpty)
    stage.add(pull)
    stage.add(pull)
    #expect(stage.selected == [pull])
    let recent = [main, next, EvClient.Repository(url: "https://github.com/x/other", branch: "dev")]
    #expect(RepositoryStage.matching(recent, " NEXT ") == [next])
    #expect(RepositoryStage.matching(recent, "x/other").count == 1)
    #expect(RepositoryStage.matching(recent, "") == recent)
}
