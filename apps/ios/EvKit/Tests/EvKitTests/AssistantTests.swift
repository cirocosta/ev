@testable import EvKit
import Foundation
import Testing

private func decoded(_ json: String) throws -> SessionInfo {
    try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
}

/// It is called by its name, never by the last thing it was asked.
@Test func anAssistantIsCalledByItsName() throws {
    let asked = #""title":"Assistant","label":{"title":"Disk space on xps"}"#
    #expect(try decoded(#"{"id":"a","assistant":{"chapter":1},\#(asked)}"#).displayTitle == "Assistant")
    #expect(try decoded(#"{"id":"a","assistant":{"chapter":2,"title":"Dot"},\#(asked)}"#).displayTitle == "Dot")
    let renamed = #"{"id":"a","assistant":{"chapter":2,"title":"Dot"},"meta":{"title":{"text":"Ada"}},\#(asked)}"#
    #expect(try decoded(renamed).displayTitle == "Ada")
    let removed = #"{"id":"a","assistant":{"chapter":2,"title":"Dot"},"meta":{"title_revision":7},\#(asked)}"#
    #expect(try decoded(removed).displayTitle == "Assistant")
    #expect(try decoded(#"{"id":"b","assistant":{"chapter":2,"previous":"a"}}"#).assistant?.previous == "a")
    #expect(try decoded(#"{"id":"a",\#(asked)}"#).displayTitle == "Disk space on xps")
}

@Test func theAssistantIsAskedForAndChecked() async throws {
    let client = ServerStub.client { index, request in
        #expect(request.httpMethod == "PUT")
        #expect(request.url?.path() == "/v1/assistant")
        return .init(body: Data((index == 0 ? #"{"id":"a"}"# : #"{"id":"a","assistant":{"chapter":3}}"#).utf8))
    }
    await #expect(throws: EvError.self) { try await client.assistant() }
    #expect(try await client.assistant().id == "a")
}
