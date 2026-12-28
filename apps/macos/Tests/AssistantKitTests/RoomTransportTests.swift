@testable import AssistantKit
import EvKit
import Foundation
import Testing

private let socket = ProcessInfo.processInfo.environment["EV_MAC_TEST_SOCKET"]

/// Admission alone never attaches sound or contacts a voice provider.
@Test(.enabled(if: socket != nil))
func `a local room stays bound to one client and attempt`() async throws {
    let http = try SocketHTTP(socket: #require(socket))
    let daemon = Daemon(http: http)
    let domain = try await daemon.host().owner
    let profile = try await daemon.create(
        NewAssistant(name: "Room test", project: nil, instructions: "Read only."), on: domain,
    )
    let chapter = try await daemon.open(.named(profile.id), on: domain)
    let attempt = UUID().uuidString.lowercased()
    do {
        let (key, first) = try await http.openRoom(session: chapter.id, attempt: attempt)
        #expect(first.captureEpoch != nil)
        #expect(first.identity == LiveRoom.Identity(room: key.room, generation: key.generation))
        let brief = try await http.room(key, kept: first)
        #expect(brief.revision == first.revision)
        #expect(brief.bytes > 0)
        let another = SocketHTTP(socket: http.socket)
        await #expect(throws: EvError.self) { _ = try await another.room(key) }
        try await http.endRoom(key)
    } catch {
        _ = await http.releaseRoom(session: chapter.id, attempt: attempt)
        throw error
    }
    #expect(await http.releaseRoom(session: chapter.id, attempt: attempt))
}

@Test func `the voice attempt cannot add HTTP headers`() async {
    let http = SocketHTTP(socket: "/missing")
    await #expect(throws: DaemonError.invalid("Invalid voice attempt.")) {
        _ = try await http.openRoom(session: newID(), attempt: "x\r\nX-Ev-Client: another")
    }
}
