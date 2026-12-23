@testable import EvKit
import Foundation
import Testing

/// The details page lists what the client holds of a session, in one
/// order, and leaves out what is empty (#1346).
@Test func aSessionsDetailsAreWhatTheClientHolds() throws {
    var info = try session(
        #""cwd":"/work/ev","repo":"cirocosta/ev","provider":"codex","model":"gpt-6.2-sol","effort":"high","#
            + #""permissions":"full-access","controller":"ev-ios-1""#
    )
    info.projectName = "ev"
    let facts = info.facts(machine: "mini")
    #expect(facts.map(\.name) == [
        "Project", "Repository", "Workspace", "Machine", "Provider", "Model", "Effort", "Permissions", "Controlled by",
    ])
    #expect(facts.map(\.value) == [
        "ev", "cirocosta/ev", "/work/ev", "mini", "codex", "gpt-6.2-sol", "High", "Full access", "ev-ios-1",
    ])
    // a chat has no workspace worth naming, and nothing empty is listed.
    let chat = try session(#""cwd":"/var/ev/3f9a","general":true,"model":"gpt-6.2-sol""#)
    #expect(chat.facts(machine: "mini").map(\.value) == ["mini", "gpt-6.2-sol"])
}

/// A machine that cannot be named is said, not left out or guessed from
/// what the entry carries (#2137).
@Test func aSessionOnAMachineWithoutANameSaysSo() throws {
    var info = try session(#""provider":"codex""#)
    info.machine = "mini"
    #expect(info.facts(machine: nil).first == SessionInfo.Fact(name: "Machine", value: "Unknown"))
    #expect(info.facts(machine: "").first == SessionInfo.Fact(name: "Machine", value: "Unknown"))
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
