@testable import EvKit
import Foundation
import Testing

private let edited = #"{"text":"Pairing fix","client":"ev-desk-1","time":"2026-11-23T10:00:00Z"}"#

/// A rename is checked against the title's revision, the seq of the
/// record that last set or cleared it, 0 when none did (#1345, #1422).
@Test func aSessionSaysWhichTitleRevisionWasSeen() throws {
    let custom = try session(#""title":"first words","meta":{"title":\#(edited),"title_revision":7}"#)
    #expect(custom.displayTitle == "Pairing fix")
    #expect(custom.meta?.titleRevision == 7)
    #expect(RenameForm(title: custom.displayTitle, info: custom).custom)
    let reset = try session(#""title":"first words","meta":{"title":null,"title_revision":9}"#)
    #expect(reset.meta?.titleRevision == 9 && !RenameForm(title: "first words", info: reset).custom)
    #expect(try session(#""title":"first words""#).meta?.titleRevision == nil)
    #expect(try RenameForm(title: "first words", info: session(#""title":"first words""#)).revision == 0)
}

/// A rename is the server's `meta.change`: the title, the revision seen
/// as its precondition, and an id that makes a repeat safe. An empty
/// title is sent as empty, which resets it to the automatic one.
@Test func aRenameIsTheMetaChangeTheServerTakes() throws {
    #expect(try json(.changeTitle("New name", revision: 7, request: "abc")) == [
        "type": .string("meta.change"), "title": .string("New name"), "request_id": .string("abc"),
        "expect": .object(["title_revision": .number(7)]),
    ])
    // never edited is said as 0, not left out: left out it guards nothing.
    #expect(try json(.changeTitle("New name", revision: 0, request: "abc"))["expect"] ==
        .object(["title_revision": .number(0)]))
    #expect(try json(.changeTitle("", revision: 7, request: "abc"))["title"] == .string(""))
}

/// automatic, a peer's title, automatic again: the same text, but the
/// sheet opened before both edits is checked against another revision
/// than one opened after, and a refresh behind the sheet changes neither.
@Test func aSaveIsBoundToTheRevisionTheSheetOpenedOn() throws {
    let before = try session(#""title":"first words""#)
    let after = try session(#""title":"first words","meta":{"title":null,"title_revision":12}"#)
    let early = RenameForm(title: "first words", info: before).request("Mine", id: { "a" })
    let late = RenameForm(title: "first words", info: after).request("Mine", id: { "a" })
    #expect(try json(early.command)["expect"] != json(late.command)["expect"])
    #expect(early.revision == 0 && late.revision == 12)
}

/// save, the receipt is lost, a refresh shows the title saved: Retry
/// sends the whole request again, the same id and revision, which the
/// server finds recorded. A refusal ends it; a conflict is shown, then
/// the next save is checked against the title it found.
@Test func anUnchangedRetryResendsTheWholeRequest() throws {
    var form = try RenameForm(
        title: "A", info: session(#""title":"A","meta":{"title":\#(edited),"title_revision":3}"#)
    )
    let first = form.request("  B \n", id: { "a" })
    #expect(first.title == "B" && first.id == "a" && first.revision == 3)
    form.failed(first, URLError(.timedOut))
    #expect(form.canSave("B"))
    #expect(form.request("B", id: { "b" }) == first)
    #expect(try json(form.request("B", id: { "b" }).command) == json(first.command))
    // another text is another request, against the same revision.
    #expect(form.request("C", id: { "b" }) == Rename(id: "b", title: "C", revision: 3))

    let mismatch = EvError(
        status: 409,
        code: "conflict",
        message: "session title changed",
        reason: "title_revision_mismatch"
    )
    let mustRebase = form.failed(first, mismatch)
    #expect(mustRebase)
    #expect(form.unconfirmed == nil && form.revision == 3)
    try form.rebase(title: "Theirs", info: session(#""meta":{"title":{"text":"Theirs"},"title_revision":8}"#))
    #expect(form.request("B", id: { "c" }) == Rename(id: "c", title: "B", revision: 8))
}

/// What is saved is the text without the space around it, within the
/// server's 200 characters; an empty one only where a title stands.
@Test func aRenameSavesOnlyAChange() throws {
    let automatic = RenameForm(title: "first words", info: nil)
    #expect(!automatic.canSave("first words") && !automatic.canSave("   ") && automatic.canSave("New"))
    let custom = try RenameForm(title: "Pairing fix", info: session(#""meta":{"title":\#(edited)}"#))
    #expect(custom.canSave("") && custom.request("   ", id: { "c" }).title.isEmpty)
    #expect(!custom.canSave(String(repeating: "a", count: 201)))

    #expect(Rename.limit == 200)
    #expect(!Rename.tooLong(String(repeating: "é", count: 200)))
    #expect(Rename.tooLong(String(repeating: "é", count: 201)))
    #expect(!Rename.tooLong("  " + String(repeating: "a", count: 200) + "  "))
}

@Test func anUnrelatedConflictOnRetryKeepsTheRenameIdentity() {
    var form = RenameForm(title: "First", info: nil)
    let request = form.request("Second")
    form.failed(request, URLError(.timedOut))
    let gateway = form.failed(request, EvError(status: 409, code: "upstream_error", message: "Proxy refused the retry"))
    #expect(!gateway)
    let busy = form.failed(request, EvError(status: 409, code: "conflict", message: "Another operation is pending"))
    #expect(!busy)
    #expect(form.request("Second") == request)
}
