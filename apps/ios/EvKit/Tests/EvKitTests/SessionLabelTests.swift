@testable import EvKit
import Foundation
import Testing

private let release = SessionLabel(named: "release")
private let backend = SessionLabel(named: "backend")
private let work = SessionLabel(id: "project:" + String(repeating: "a", count: 32), name: "Work")

private func labelled(_ labels: [SessionLabel], revision: Int, life: String = "life") throws -> SessionInfo {
    let encoded = try JSONEncoder().encode(labels)
    let list = try #require(String(validating: encoded, as: UTF8.self))
    return try session(#""incarnation":"\#(life)","labels":\#(list),"label_revision":\#(revision)"#)
}

/// Labels are read by name whatever order the server keeps them in, and
/// an entry of a server without them has none.
@Test func aSessionCarriesItsLabels() throws {
    let info = try labelled([release, work, backend], revision: 7)
    #expect(info.labels.map(\.name) == ["backend", "release", "Work"])
    #expect(info.labelRevision == 7)
    let older = try session(#""title":"plain""#)
    #expect(older.labels.isEmpty && older.labelRevision == 0)
}

@Test func aServerSaysWhetherItKeepsLabels() throws {
    let info = { (json: String) in try JSONDecoder().decode(ServerInfo.self, from: Data(json.utf8)) }
    #expect(try info(#"{"api":12,"capabilities":["session-labels-v1"]}"#).hasSessionLabels)
    #expect(try !info(#"{"api":12,"capabilities":["schedules-v1"]}"#).hasSessionLabels)
}

/// The id Desk makes from the same name (`edit_labels` in ev-desk).
@Test func aNewLabelHasTheIdEveryClientGivesItsName() {
    #expect(release.id == "3a5ba76cad016fde2245929d0a1761f9")
    #expect(SessionLabel(named: "Release").id != release.id)
    #expect(SessionLabel.problem(with: "side project") == nil)
    #expect(SessionLabel.problem(with: String(repeating: "é", count: 128)) == nil)
    #expect(SessionLabel.problem(with: String(repeating: "é", count: 129)) != nil)
    #expect(SessionLabel.problem(with: "a,b") != nil && SessionLabel.problem(with: "a\nb") != nil)
}

@Test func aLabelSaveReplacesTheSetThatWasSeen() async throws {
    var form = try LabelForm(info: labelled([release], revision: 3))
    #expect(!form.canSave)
    form.toggle(work)
    form.toggle(release)
    #expect(form.canSave && form.chosen == [work])
    let edit = form.request { "r1" }
    let client = ServerStub.client { _, request in
        #expect(request.httpMethod == "PUT" && request.url?.path() == "/v1/sessions/s/labels")
        let body = try? JSONDecoder().decode(JSONValue.self, from: request.httpBody ?? request.bodyStreamData())
        #expect(body == .object([
            "request_id": .string("r1"), "expected_incarnation": .string("life"), "expected_revision": .number(3),
            "labels": .array([.object(["id": .string(work.id), "name": .string("Work")])]),
        ]))
        let receipt = #"{"request_id":"r1","revision":4,"current_revision":4,"#
            + #""labels":[{"id":"\#(work.id)","name":"Work"}]}"#
        return .init(body: Data(receipt.utf8))
    }
    let saved = try await client.setLabels("s", edit)
    #expect(saved.labels == [work] && saved.revision == 4)
}

/// An answer about another request says nothing of this one.
@Test func aReceiptForAnotherEditIsNotTaken() async throws {
    let form = try LabelForm(info: labelled([], revision: 0))
    let client = ServerStub.client { _, _ in
        .init(body: Data(#"{"request_id":"other","revision":1,"current_revision":1,"labels":[]}"#.utf8))
    }
    await #expect(throws: EvError.self) { try await client.setLabels("s", form.request()) }
}

/// The answer is lost: the same labels go again as the same request, and
/// a refusal of the retry does not settle the first send. Other labels
/// are another request.
@Test func anUncertainLabelSaveGoesAgainAsItWas() throws {
    var form = try LabelForm(info: labelled([release], revision: 3))
    form.toggle(backend)
    let first = form.request { "r1" }
    let lost = form.failed(first, URLError(.timedOut))
    #expect(!lost && form.canSave)
    #expect(form.request { "r2" } == first)
    _ = form.failed(first, EvError(status: 401, code: "unauthorized", message: ""))
    #expect(form.request { "r2" } == first)
    form.toggle(work)
    #expect(form.request { "r2" }.id == "r2" && form.request { "r2" }.revision == 3)
}

@Test func aRefusedLabelSaveIsSettled() throws {
    var form = try LabelForm(info: labelled([], revision: 0))
    form.toggle(backend)
    let first = form.request { "r1" }
    let conflict = form.failed(first, EvError(status: 400, code: "invalid", message: "no"))
    #expect(!conflict && form.request { "r2" }.id == "r2")
}

/// Someone else changed the labels: nothing of theirs is overwritten. The
/// sheet takes what is there now, keeps what the person did over it, and
/// the next save names the new revision.
@Test func aLabelConflictKeepsBothEdits() throws {
    var form = try LabelForm(info: labelled([release, work], revision: 3))
    form.toggle(release)
    form.toggle(backend)
    let first = form.request { "r1" }
    let stale = EvError(status: 409, code: "conflict", message: "session labels changed; reload before editing")
    let conflict = form.failed(first, stale)
    #expect(conflict)
    let theirs = SessionLabel(named: "theirs")
    let moved = try form.moved(to: labelled([release, work, theirs], revision: 5))
    #expect(moved)
    #expect(form.saved.map(\.name) == ["release", "theirs", "Work"])
    #expect(form.chosen.map(\.name) == ["backend", "theirs", "Work"])
    let next = form.request { "r2" }
    #expect(next.id == "r2" && next.revision == 5)

    // a conflict about something else moves nothing, and the save that
    // may have landed keeps its identity.
    _ = form.failed(next, URLError(.timedOut))
    _ = form.failed(next, EvError(status: 409, code: "conflict", message: "busy"))
    let same = try form.moved(to: labelled([release, work, theirs], revision: 5))
    #expect(!same && form.request { "r3" } == next)
}

@Test func aSessionTakesAtMostThirtyTwoLabels() throws {
    var form = try LabelForm(info: labelled([], revision: 0))
    for n in 0 ..< 33 {
        form.toggle(SessionLabel(named: "\(n)"))
    }
    #expect(form.isFull && form.chosen.count == 32)
}

/// Left out, no labels and some are three different requests to create.
@Test func aStartSendsTheLabelsItWasGiven() async throws {
    let entry = Data(#"{"id":"s","status":"idle"}"#.utf8)
    let sent = { (request: URLRequest) -> JSONValue? in
        let data = request.httpBody ?? request.bodyStreamData()
        guard case let .object(body)? = try? JSONDecoder().decode(JSONValue.self, from: data) else { return nil }
        return body["labels"]
    }
    let want = JSONValue.array([.object(["id": .string(work.id), "name": .string("Work")])])
    for (labels, wire) in [(nil, nil), ([], .array([])), ([work], want)] as [([SessionLabel]?, JSONValue?)] {
        let folder = ServerStub.client { _, request in
            #expect(sent(request) == wire)
            return .init(body: entry)
        }
        _ = try await folder.createSession(id: "s", place: .ownFolder, labels: labels)
        let checkout = ServerStub.client { _, request in
            #expect(sent(request) == wire)
            return .lines(
                [#"{"type":"result","result":{"id":"s","volume":{"inputs":[]},"provisioning":{"ready":true}}}"#]
            )
        }
        let repository = EvClient.Repository(url: "https://github.com/a/b", branch: "")
        for try await _ in checkout.createSession(id: "s", from: [repository], labels: labels) {}
    }
}
