@testable import EvKit
import Foundation
import Testing

private enum SessionRoute: CaseIterable {
    case create, fork, detail

    func get(_ client: EvClient) async throws -> SessionInfo {
        switch self {
        case .create: try await client.createSession(id: "requested", place: .ownFolder)
        case .fork: try await client.fork("source", id: "requested", at: 3)
        case .detail: try await client.session("requested")
        }
    }
}

/// A decoded success must name the requested destination.
@Test(arguments: SessionRoute.allCases)
private func sessionResponseNamesRequestedSession(route: SessionRoute) async throws {
    let client = ServerStub.client { index, _ in
        let id = index == 0 ? "other" : "requested"
        return .init(body: Data("{\"id\":\"\(id)\"}".utf8))
    }
    do {
        _ = try await route.get(client)
        Issue.record("accepted a different session")
    } catch let error as EvError {
        #expect(error.status == 502)
        #expect(error.code == "invalid_result")
        #expect(!error.isRefusal)
    }
    let recovered = try await route.get(client)
    #expect(recovered.id == "requested")
}
