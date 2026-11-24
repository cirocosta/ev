@testable import ev
import EvKit
import Foundation
import Testing

@MainActor
private func model(_ lists: Lists) throws -> SessionsModel {
    let a = try #require(URL(string: "http://a.test:7448"))
    return SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: a, token: ""))], fetch: lists.fetch)
}

/// One refresh of the model, answered by `answer` once its request is in.
@MainActor
private func poll(_ model: SessionsModel, _ lists: Lists, _ n: Int, _ answer: (Int) throws -> Void) async throws {
    let refresh = Task { await model.refresh() }
    await lists.settle(requests: n + 1)
    try answer(n)
    await refresh.value
}

/// A server whose list is as it was sends no rows, and the rows kept are
/// not labelled or put in order again; the machine still counts as
/// reached, also after a failure. A change is asked for with the tag of
/// the list it replaces (#1414).
@MainActor
@Test
func anUnchangedListIsKeptAsItIs() async throws {
    let lists = Lists()
    let model = try model(lists)
    try await poll(model, lists, 0) { try lists.answer($0, title: "same", tag: "v1") }
    #expect(model.decorated == 1)
    for n in 1 ... 20 {
        try await poll(model, lists, n) { lists.answerUnchanged($0) }
    }
    #expect(lists.tags == [nil] + Array(repeating: "v1", count: 20))
    #expect(model.decorated == 1 && model.arranges == 1)
    #expect(model.sessions.map(\.displayTitle) == ["same"])

    try await poll(model, lists, 21) { lists.fail($0) }
    #expect(model.error != nil)
    try await poll(model, lists, 22) { lists.answerUnchanged($0) }
    #expect(model.error == nil && model.reach == .some)
    #expect(model.decorated == 1 && model.sessions.map(\.displayTitle) == ["same"])

    try await poll(model, lists, 23) { try lists.answer($0, title: "new", tag: "v2") }
    #expect(model.decorated == 2 && model.sessions.map(\.displayTitle) == ["new"])
    try await poll(model, lists, 24) { lists.answerUnchanged($0) }
    #expect(lists.tags[24] == "v2" && model.decorated == 2)
}

/// "Unchanged" is about the list its request named. When an older
/// request's answer was shown in between, that is no longer the list
/// kept: the rows stay, and the next request asks in full (#1414).
@MainActor
@Test
func unchangedIsAboutTheListItsRequestNamed() async throws {
    let lists = Lists()
    let model = try model(lists)
    try await poll(model, lists, 0) { try lists.answer($0, title: "one", tag: "v1") }

    // two requests overlap, both asked with v1.
    let first = Task { await model.refresh() }
    await lists.settle(requests: 2)
    let second = Task { await model.refresh() }
    await lists.settle(requests: 3)
    #expect(lists.tags == [nil, "v1", "v1"])
    // the first saw a change. the second, made later, says the list is as
    // it was at v1: the server's list went back, or its answer is late.
    try lists.answer(1, title: "two", tag: "v2")
    await first.value
    lists.answerUnchanged(2)
    await second.value
    #expect(model.sessions.map(\.displayTitle) == ["two"])

    try await poll(model, lists, 3) { try lists.answer($0, title: "one", tag: "v1") }
    #expect(lists.tags[3] == nil)
    #expect(model.sessions.map(\.displayTitle) == ["one"])
}

/// A project renamed while the list stays as it was: the rows kept are
/// labelled again, though the server sent none.
@MainActor
@Test
func keptRowsAreLabelledAgainWhenANameChanges() async throws {
    let lists = Lists()
    let model = try model(lists)
    try await poll(model, lists, 0) { try lists.answer($0, title: "same", tag: "v1", projects: ["p": "Old"]) }
    #expect(model.sessions.map(\.projectName) == ["Old"])
    try await poll(model, lists, 1) { lists.answerUnchanged($0, projects: ["p": "New"]) }
    #expect(model.sessions.map(\.projectName) == ["New"])
    #expect(model.decorated == 2)
    // and not again while the names stay.
    try await poll(model, lists, 2) { lists.answerUnchanged($0, projects: ["p": "New"]) }
    #expect(model.decorated == 2 && model.arranges == 2)
}

/// A project renamed or made on the server while its list stays as it
/// was is learned on the rounds that ask a machine who it is, and the
/// rows and the library's counts take the new name together (#1414).
@MainActor
@Test
func aProjectRenamedOnTheServerIsLearnedWhileTheListStays() async throws {
    let lists = Lists()
    let model = try model(lists)
    try await poll(model, lists, 0) { try lists.answer($0, title: "same", tag: "v1", projects: ["p": "Old"]) }
    #expect(model.projectCounts == ["Old": 1])
    // from now on the server calls p "New" and has a project q, and says
    // so only to a request that asks for its projects.
    let catalog = ["p": "New", "q": "Made"]
    for n in 1 ... 10 {
        try await poll(model, lists, n) { lists.answerUnchanged($0, projects: lists.askedProjects[$0] ? catalog : nil) }
    }
    #expect(lists.askedProjects == [true] + Array(repeating: false, count: 9) + [true])
    #expect(model.sessions.map(\.projectName) == ["New"])
    #expect(model.projectCounts == ["New": 1])
    #expect(model.projectNamesAcross == ["Made", "New"])
}
