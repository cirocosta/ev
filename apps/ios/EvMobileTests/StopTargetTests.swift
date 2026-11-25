@testable import ev
import EvKit
import Foundation
import Testing

/// The server treats an absent expect as permission to stop any turn.
@Test func stopKeepsTheTurnOnItsButton() throws {
    var state = SessionModel.State()
    state.runningTurn = "first"
    let command = try #require(state.stopCommand)
    state.runningTurn = nil
    #expect(state.stopCommand == nil)
    state.runningTurn = ""
    #expect(state.stopCommand == nil)
    state.runningTurn = "replacement"
    let body = try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode(command)) as? [String: Any])
    #expect(body["expect"] as? [String: String] == ["turn": "first"])
}
