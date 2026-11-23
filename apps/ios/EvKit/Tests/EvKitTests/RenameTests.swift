@testable import EvKit
import Foundation
import Testing

private func session(_ fields: String) throws -> SessionInfo {
    try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s","status":"idle",\#(fields)}"#.utf8))
}

private let edited = #"{"text":"Pairing fix","client":"ev-desk-1","time":"2026-11-23T10:00:00Z"}"#

/// The title a client saw is what a rename is guarded by: the custom
/// title exactly as the server sent it, or that it was automatic (#1345).
@Test func aSessionSaysWhichTitleWasSeen() throws {
    let custom = try session(#""title":"first words","meta":{"title":\#(edited)}"#)
    #expect(custom.displayTitle == "Pairing fix")
    #expect(try custom.titleSeen == .custom(JSONDecoder().decode(JSONValue.self, from: Data(edited.utf8))))
    #expect(try session(#""title":"first words""#).titleSeen == .automatic)
    #expect(try session(#""title":"first words","meta":{"title":null}"#).titleSeen == .automatic)
    #expect(try session(#""title":"first words","meta":{"description":{"text":"d"}}"#).titleSeen == .automatic)
    // an older server's bare title has nothing to compare with.
    #expect(try session(#""meta":{"title":"Pairing fix"}"#).titleSeen == .unknown)
}

/// A rename is the server's `meta.change`: the title, the title seen as
/// its precondition, and an id that makes a repeat safe. An empty title
/// is sent as empty, which resets it to the automatic one.
@Test func aRenameIsTheMetaChangeTheServerTakes() throws {
    let seen = try JSONDecoder().decode(JSONValue.self, from: Data(edited.utf8))
    #expect(try json(.changeTitle("New name", seen: .custom(seen), request: "abc")) == [
        "type": .string("meta.change"), "title": .string("New name"), "request_id": .string("abc"),
        "expect": .object(["title": seen]),
    ])
    // automatic is said as null, not left out: left out it guards nothing.
    #expect(try json(.changeTitle("New name", seen: .automatic, request: "abc"))["expect"] ==
        .object(["title": .null]))
    #expect(try json(.changeTitle("New name", seen: .unknown, request: "abc"))["expect"] == nil)
    #expect(try json(.changeTitle("", seen: .custom(seen), request: "abc"))["title"] == .string(""))
}

/// What is saved is the text without the space around it, within the
/// server's 200 characters. A save whose outcome is unknown goes again as
/// the same request; another text, or another title seen, is another.
@Test func aRenameKeepsItsIdentityOnlyForTheSameRequest() {
    let first = Rename.next(after: nil, text: "  New name \n", seen: .automatic, id: { "a" })
    #expect(first.title == "New name" && first.id == "a")
    #expect(Rename.next(after: first, text: "New name", seen: .automatic, id: { "b" }) == first)
    #expect(Rename.next(after: first, text: "Newer name", seen: .automatic, id: { "b" }).id == "b")
    #expect(Rename.next(after: first, text: "New name", seen: .unknown, id: { "b" }).id == "b")
    // empty resets the title.
    #expect(Rename.next(after: nil, text: "   ", seen: .automatic, id: { "c" }).title.isEmpty)

    #expect(Rename.limit == 200)
    #expect(!Rename.tooLong(String(repeating: "é", count: 200)))
    #expect(Rename.tooLong(String(repeating: "é", count: 201)))
    #expect(!Rename.tooLong("  " + String(repeating: "a", count: 200) + "  "))
}
