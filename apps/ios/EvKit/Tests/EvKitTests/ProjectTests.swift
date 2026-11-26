@testable import EvKit
import Foundation
import Testing

@Test func aProjectCreateRetryFindsItsOwnWrite() async throws {
    let id = "1a438de5a06544a6a8b886e77ee0a38b"
    let client = ServerStub.client { index, _ in
        switch index {
        case 0: .init(
                status: 409,
                body: Data(#"{"code":"conflict","error":"project changed; reload the catalog and retry"}"#.utf8)
            )
        default: .init(body: Data(#"[{"id":"other","name":"Dogfood"},{"id":"\#(id)","name":"Dogfood"}]"#.utf8))
        }
    }

    let created = try await client.createProject(id: id, name: "Dogfood")
    #expect(created == Project(id: id, name: "Dogfood"))
    let requests = ServerStub.requests(of: client)
    #expect(requests.map(\.httpMethod) == ["PUT", "GET"])
    #expect(requests.map { $0.url?.path } == ["/v1/projects/\(id)", "/v1/projects"])
}
