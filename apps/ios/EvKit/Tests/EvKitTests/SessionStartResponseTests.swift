@testable import EvKit
import Foundation
import Testing

/// A decoded success can still name another session. The Start caller
/// uses this ID as the destination of the person's first message.
@Test func aPlainStartOpensOnlyTheRequestedSession() async throws {
    let client = ServerStub.client { index, _ in
        let id = index == 0 ? "other" : "requested"
        return .init(body: Data("{\"id\":\"\(id)\"}".utf8))
    }
    do {
        _ = try await client.createSession(id: "requested", place: .ownFolder)
        Issue.record("accepted a different session")
    } catch let error as EvError {
        #expect(error.code == "invalid_result")
        #expect(!error.isRefusal)
    }
    let recovered = try await client.createSession(id: "requested", place: .ownFolder)
    #expect(recovered.id == "requested")
}
