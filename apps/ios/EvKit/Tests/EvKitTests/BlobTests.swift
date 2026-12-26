@testable import EvKit
import Foundation
import Testing

private let ref = String(repeating: "ab", count: 32)

@Test func uploadsUseTheRequestedSessionRoute() async throws {
    let bytes = Data([0x89, 0x50, 0x4E, 0x47])
    let client = ServerStub.client { _, request in
        #expect(request.httpMethod == "POST")
        #expect(request.value(forHTTPHeaderField: "Content-Type") == "image/png")
        #expect((request.httpBody ?? bodyData(request)) == bytes)
        return .init(body: Data(#"{"ref":"\#(ref)","mime":"image/png"}"#.utf8))
    }
    let guarded = try await client.uploadBlob(
        "s",
        expectedIncarnation: "first-life",
        data: bytes,
        mime: "image/png",
        name: "image"
    )
    let plain = try await client.uploadBlob("s", data: bytes, mime: "image/png", name: "image")
    #expect(guarded == Attachment(ref: ref, name: "image", mime: "image/png"))
    #expect(plain == guarded)
    #expect(ServerStub.requests(of: client).map { $0.url?.path } == [
        "/v1/sessions/s/incarnations/first-life/blobs", "/v1/sessions/s/blobs",
    ])
}

@Test(arguments: [404, 409])
func refusedUploadNeverFallsBackToAnUnguardedPost(status: Int) async {
    let client = ServerStub.client { _, _ in
        let body = status == 409
            ? #"{"code":"conflict","reason":"session_incarnation_mismatch"}"#
            : #"{"code":"not_found"}"#
        return .init(status: status, body: Data(body.utf8))
    }
    let error = await #expect(throws: EvError.self) {
        try await client.uploadBlob("s", expectedIncarnation: "old", data: Data([1]), mime: "image/png", name: "image")
    }
    #expect(error?.status == status)
    if status == 409 {
        #expect(error?.reason == "session_incarnation_mismatch")
    }
    #expect(ServerStub.requests(of: client).map { $0.url?.path } == ["/v1/sessions/s/incarnations/old/blobs"])
}

@Test func guardedUploadsRequireTwoPathComponents() async {
    let client = ServerStub.client { _, _ in .init() }
    for invalid in ["", " ", ".", "..", "a/b", "a\\b"] {
        for (session, incarnation) in [(invalid, "life"), ("s", invalid)] {
            await #expect(throws: EvError.self) {
                try await client.uploadBlob(
                    session,
                    expectedIncarnation: incarnation,
                    data: Data([1]),
                    mime: "image/png",
                    name: "photo"
                )
            }
        }
    }
    #expect(ServerStub.requests(of: client).isEmpty)
}

@Test func blobReadsTheSessionsAttachment() async throws {
    let bytes = Data([0x89, 0x50, 0x4E, 0x47])
    let client = ServerStub.client { _, _ in ServerStub.Answer(body: bytes) }
    #expect(try await client.blob("demo", ref: ref) == bytes)
    let asked = ServerStub.requests(of: client)
    #expect(asked.map { $0.url?.path } == ["/v1/sessions/demo/blobs/\(ref)"])
    #expect(asked.first?.httpMethod == "GET")
}

@Test func blobReportsAMissingAttachment() async {
    let client = ServerStub.client { _, _ in
        ServerStub.Answer(status: 404, body: Data(#"{"error":"no such blob","code":"not_found"}"#.utf8))
    }
    let error = await #expect(throws: EvError.self) { try await client.blob("demo", ref: ref) }
    #expect(error?.status == 404)
}

@Test func blobRefusesARefThatIsNotADigest() async {
    let client = ServerStub.client { _, _ in ServerStub.Answer() }
    for bad in ["", "../info", "ab/cd", String(repeating: "a", count: 65)] {
        await #expect(throws: EvError.self) { try await client.blob("demo", ref: bad) }
    }
    #expect(ServerStub.requests(of: client).isEmpty)
}
