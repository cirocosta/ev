@testable import AssistantKit
import EvKit
import Foundation
import Testing

private let socket = ProcessInfo.processInfo.environment["EV_MAC_TEST_SOCKET"]

@Test func `live voice checks configuration without reserving a room`() async throws {
    let s = SampleChapter()
    let same = Data("{\(s.identity),\"status\":\"idle\"}".utf8)
    let script = ScriptedHTTP(on: s.domain, [.success(same), .success(Data(#""disabled""#.utf8))])
    let target = try Target(domain: s.domain, chapter: s.chapter())
    let link = LocalRoom(daemon: Daemon(http: script), target: target)
    await #expect(throws: DaemonError.self) { try await link.check() }
    #expect(await script.calls == ["GET \(target.path)", "GET \(target.path)/voice/rooms"])
}

@Test func `a change of host, owner or incarnation prevents voice admission`() async throws {
    let s = SampleChapter()
    let target = try Target(domain: s.domain, chapter: s.chapter())
    let other = ScriptedHTTP(on: SampleChapter().domain)
    let swapped = LocalRoom(daemon: Daemon(http: other), target: target)
    await #expect(throws: DaemonError.self) { try await swapped.check() }
    #expect(await other.calls.isEmpty)
    for changed in [
        s.identity.replacingOccurrences(of: s.life, with: newID()),
        s.identity.replacingOccurrences(of: #""chapter":3"#, with: #""chapter":3,"owner":"\#(newID())""#),
    ] {
        let script = ScriptedHTTP(on: s.domain, [.success(Data("{\(changed),\"status\":\"idle\"}".utf8))])
        let link = LocalRoom(daemon: Daemon(http: script), target: target)
        do {
            _ = try await link.open(session: target.session, attempt: UUID().uuidString.lowercased())
            Issue.record("opened a stale room")
        } catch let error as EvError {
            #expect(error.isRefusal)
        }
        #expect(await script.calls == ["GET \(target.path)"])
    }
}

@Test(.enabled(if: socket != nil))
func `local dictation can finish without audio or report the server setup`() async throws {
    let path = try #require(socket)
    let stream = try DictationStream(daemon: Daemon(socket: path))
    defer { stream.close() }
    do {
        try await stream.ready()
    } catch let DaemonError.invalid(detail) {
        #expect(detail.contains("codex login") || detail.contains("Enable dictation"))
        return
    }
    let empty = DictationStream.Audio.makeStream()
    empty.continuation.finish()
    let text = try await stream.transcribe(empty.stream) { _ in Issue.record("unexpected preview") }
    #expect(text.isEmpty)
}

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
