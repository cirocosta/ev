@testable import EvKit
import Foundation
import Testing

private func session(_ fields: String) throws -> SessionInfo {
    try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s","status":"idle",\#(fields)}"#.utf8))
}

/// The details page lists what the client holds of a session, in one
/// order, and leaves out what is empty (#1346).
@Test func aSessionsDetailsAreWhatTheClientHolds() throws {
    var info = try session(
        #""cwd":"/work/ev","repo":"cirocosta/ev","provider":"codex","model":"gpt-6.2-sol","effort":"high","#
            + #""permissions":"full-access","controller":"ev-ios-1""#
    )
    info.projectName = "ev"
    #expect(info.facts.map(\.name) == [
        "Project", "Repository", "Workspace", "Provider", "Model", "Effort", "Permissions", "Controlled by",
    ])
    #expect(info.facts.map(\.value) == [
        "ev", "cirocosta/ev", "/work/ev", "codex", "gpt-6.2-sol", "High", "Full access", "ev-ios-1",
    ])
    // a chat has no workspace worth naming, and nothing empty is listed.
    let chat = try session(#""cwd":"/var/ev/3f9a","general":true,"model":"gpt-6.2-sol""#)
    #expect(chat.facts == [SessionInfo.Fact(name: "Model", value: "gpt-6.2-sol")])
}

/// What a session is about: a person's description first, then what the
/// server's observer says of it.
@Test func aSessionIsDescribedInTheWordsThereAre() throws {
    let label = #""label":{"title":"t","summary":"Fixed the pairing test.","briefing":"Waiting for review."}"#
    #expect(try session(label + #","meta":{"description":{"text":"The pairing fix"}}"#).about == "The pairing fix")
    #expect(try session(label).about == "Fixed the pairing test.")
    #expect(try session(#""label":{"title":"t","briefing":"Waiting for review."}"#).about == "Waiting for review.")
    #expect(try session(#""title":"plain""#).about.isEmpty)
}
