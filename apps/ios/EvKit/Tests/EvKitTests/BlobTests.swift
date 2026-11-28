@testable import EvKit
import Foundation
import Testing

private let ref = String(repeating: "ab", count: 32)

@Test func blobReadsTheSessionsAttachment() async throws {
    let bytes = Data([0x89, 0x50, 0x4E, 0x47])
    let client = ServerStub.client { _, _ in ServerStub.Answer(body: bytes) }
    #expect(try await client.blob("demo", ref: ref) == bytes)
    let asked = ServerStub.requests(of: client)
    #expect(asked.map { $0.url?.path } == ["/v1/sessions/demo/blobs/\(ref)"])
    #expect(asked.first?.httpMethod == "GET")
}

@Test func blobReportsAMissingAttachment() async throws {
    let client = ServerStub.client { _, _ in
        ServerStub.Answer(status: 404, body: Data(#"{"error":"no such blob","code":"not_found"}"#.utf8))
    }
    let error = await #expect(throws: EvError.self) { try await client.blob("demo", ref: ref) }
    #expect(error?.status == 404)
}

@Test func blobRefusesARefThatIsNotADigest() async throws {
    let client = ServerStub.client { _, _ in ServerStub.Answer() }
    for bad in ["", "../info", "ab/cd", String(repeating: "a", count: 65)] {
        await #expect(throws: EvError.self) { try await client.blob("demo", ref: bad) }
    }
    #expect(ServerStub.requests(of: client).isEmpty)
}
