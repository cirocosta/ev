@testable import EvKit
import Foundation
import Testing

private let release = SessionLabel(key: "stage", value: "release")
private let backend = SessionLabel(key: "area", value: "backend")
private let work = SessionLabel(key: "project", value: "Work")

private func labelled(_ labels: [SessionLabel], revision: Int, life: String = "life") throws -> SessionInfo {
    let encoded = try JSONEncoder().encode(labels)
    let list = try #require(String(validating: encoded, as: UTF8.self))
    return try session(#""incarnation":"\#(life)","labels":\#(list),"label_revision":\#(revision)"#)
}

@Test func aSessionCarriesItsLabels() throws {
    let wire = try session(#""labels":[{"key":"project","value":"ev"}]"#)
    #expect(wire.labels == [SessionLabel(key: "project", value: "ev")])
    let info = try labelled([release, work, backend], revision: 7)
    #expect(info.labels == [backend, work, release])
    #expect(info.place == "area=backend, project=Work, stage=release")
    #expect(info.labelRevision == 7)
    let empty = try session(#""title":"plain""#)
    #expect(empty.labels.isEmpty && empty.labelRevision == 0)
}

/// A malformed list must not look like an empty list ready to replace.
@Test func aSessionRejectsInvalidLabels() {
    #expect(throws: DecodingError.self) { try session(#""labels":[{"id":"obsolete","name":"tag"}]"#) }
    #expect(throws: DecodingError.self) { try labelled([work, work], revision: 1) }
    #expect(throws: DecodingError.self) { try labelled([SessionLabel(key: "k", value: "")], revision: 1) }
    let tooMany = (0 ... 32).map { SessionLabel(key: "\($0)", value: "v") }
    #expect(throws: DecodingError.self) { try labelled(tooMany, revision: 1) }
}

@Test func aServerSaysWhetherItKeepsLabels() throws {
    let info = { (json: String) in try JSONDecoder().decode(ServerInfo.self, from: Data(json.utf8)) }
    #expect(try info(#"{"api":12,"capabilities":["session-labels-v2"]}"#).hasSessionLabels)
    #expect(try !info(#"{"api":12,"capabilities":["session-labels-v1"]}"#).hasSessionLabels)
}

@Test func labelKeysAreASCIIAndValuesAreTrimmedUTF8() {
    #expect(SessionLabel.problem(key: "2a-Z/._", value: "side project = ev") == nil)
    #expect(SessionLabel
        .problem(key: String(repeating: "a", count: 128), value: String(repeating: "é", count: 128)) == nil)
    for key in ["", "é", "kK", "k&", "a b", ".a", "a=", String(repeating: "a", count: 129)] {
        #expect(SessionLabel.problem(key: key, value: "v") != nil)
    }
    for value in ["", " a", "a\u{a0}", "a,b", "a,\u{301}", "a\nb", "a\u{80}", String(repeating: "é", count: 129)] {
        #expect(SessionLabel.problem(key: "key", value: value) != nil)
    }
}

@Test func labelIdentityAndOrderUseTheOriginalBytes() throws {
    let composed = SessionLabel(key: "k", value: "é")
    let decomposed = SessionLabel(key: "k", value: "e\u{301}")
    let uppercase = SessionLabel(key: "K", value: "é")
    let pairs = Set([composed, decomposed, uppercase])
    #expect(pairs.sorted() == [uppercase, decomposed, composed])
    var form = try LabelForm(info: labelled([composed], revision: 1))
    form.toggle(decomposed)
    #expect(form.canSave && form.chosen == [decomposed])
    form.toggle(composed)
    #expect(!form.canSave && form.chosen == [composed])
    let edit = LabelEdit(id: "q", incarnation: "life", revision: 1, labels: [composed, uppercase])
    #expect(edit.labels == [uppercase, composed])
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
            "labels": .array([.object(["key": .string("project"), "value": .string("Work")])]),
        ]))
        let receipt = #"{"request_id":"r1","revision":4,"current_revision":4,"#
            + #""labels":[{"key":"project","value":"Work"}]}"#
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
    let theirs = SessionLabel(key: "team", value: "theirs")
    let moved = try form.moved(to: labelled([release, work, theirs], revision: 5))
    #expect(moved)
    #expect(form.saved == [work, release, theirs])
    #expect(form.chosen == [backend, work, theirs])
    let next = form.request { "r2" }
    #expect(next.id == "r2" && next.revision == 5)

    // a conflict about something else moves nothing, and the save that
    // may have landed keeps its identity.
    _ = form.failed(next, URLError(.timedOut))
    _ = form.failed(next, EvError(status: 409, code: "conflict", message: "busy"))
    let same = try form.moved(to: labelled([release, work, theirs], revision: 5))
    #expect(!same && form.request { "r3" } == next)
}

@Test func aConflictKeepsAnUpdatedKeyAndDiscardsAnEditForAnotherIncarnation() throws {
    let personal = SessionLabel(key: "project", value: "home")
    let other = SessionLabel(key: "project", value: "ev")
    var form = try LabelForm(info: labelled([work], revision: 1))
    form.toggle(personal)
    form.toggle(backend)
    let moved = try form.moved(to: labelled([other], revision: 2))
    #expect(moved && form.chosen == [backend, other])
    form.toggle(other)
    let removed = try form.moved(to: labelled([personal], revision: 3))
    #expect(removed && form.chosen == [backend, personal])
    let replaced = try form.moved(to: labelled([release], revision: 0, life: "replacement"))
    #expect(replaced && form.chosen == [release] && !form.canSave)
}

@Test func aReceiptMustMatchTheExactValues() async throws {
    let edit = LabelEdit(
        id: "r", incarnation: "s", revision: 1, labels: [SessionLabel(key: "k", value: "e\u{301}")]
    )
    let client = ServerStub.client { _, _ in
        .init(body: Data(#"{"request_id":"r","revision":2,"labels":[{"key":"k","value":"é"}]}"#.utf8))
    }
    await #expect(throws: EvError.self) { try await client.setLabels("s", edit) }
}

@Test func aSessionTakesAtMostThirtyTwoLabels() throws {
    var form = try LabelForm(info: labelled([], revision: 0))
    for n in 0 ..< 33 {
        form.toggle(SessionLabel(key: "\(n)", value: "v"))
    }
    #expect(form.isFull && form.chosen.count == 32)
    let replacement = SessionLabel(key: "0", value: "other")
    form.toggle(replacement)
    #expect(form.chosen.count == 32 && form.chosen.first == replacement)
    form.toggle(replacement)
    #expect(!form.isFull && form.chosen.count == 31)
}

/// Left out, no labels and some are three different requests to create.
@Test func aStartSendsTheLabelsItWasGiven() async throws {
    let entry = Data(#"{"id":"s","status":"idle"}"#.utf8)
    let sent = { (request: URLRequest) -> JSONValue? in
        let data = request.httpBody ?? request.bodyStreamData()
        guard case let .object(body)? = try? JSONDecoder().decode(JSONValue.self, from: data) else { return nil }
        return body["labels"]
    }
    let want = JSONValue.array([
        .object(["key": .string("project"), "value": .string("Work")]),
        .object(["key": .string("stage"), "value": .string("release")]),
    ])
    for (labels, wire) in [(nil, nil), ([], .array([])), ([release, work], want)] as [([SessionLabel]?, JSONValue?)] {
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
