@testable import EvKit
import Foundation
import os
import Testing

private func list(_ count: Int, title: String) -> Data {
    let rows = (0 ..< count).map {
        #"{"id":"s\#($0)","title":"\#(title)","status":"idle","updated":"2026-11-21T20:00:00Z"}"#
    }
    return Data("[\(rows.joined(separator: ","))]".utf8)
}

/// A list of a thousand sessions polled twenty times while nothing
/// changes, then once after a change: the unchanged polls are asked with
/// the tag, answered 304 with no body, and decode no row (#1414).
@Test func anUnchangedListIsNotDecodedAgain() async throws {
    // what the server saw: the tag each request carried, and the bytes of
    // each answer.
    let seen = OSAllocatedUnfairLock(initialState: (tags: [String?](), bytes: [Int]()))
    let client = ServerStub.client { n, request in
        let asked = request.value(forHTTPHeaderField: "If-None-Match")
        let now = n <= 20 ? "\"v1\"" : "\"v2\""
        var answer = ServerStub.Answer(headers: ["ETag": now])
        if asked == now {
            answer.status = 304
        } else {
            answer.body = list(1000, title: now == "\"v1\"" ? "old" : "new")
        }
        let sent = answer.body.count
        seen.withLock {
            $0.tags.append(asked)
            $0.bytes.append(sent)
        }
        return answer
    }
    var tag: String?
    var decoded = 0
    var unchanged = 0
    var titles: Set<String> = []
    for _ in 0 ..< 22 {
        let answer = try await client.sessions(unless: tag)
        tag = answer.tag
        decoded += answer.sessions?.count ?? 0
        unchanged += answer.sessions == nil ? 1 : 0
        titles.formUnion(answer.sessions?.map(\.displayTitle) ?? [])
    }
    #expect(unchanged == 20)
    #expect(decoded == 2000)
    #expect(titles == ["old", "new"])
    #expect(tag == "\"v2\"")
    let (tags, bytes) = seen.withLock { ($0.tags, $0.bytes) }
    #expect(tags == [nil] + Array(repeating: "\"v1\"", count: 21))
    #expect(bytes.filter { $0 > 0 }.count == 2)
}

/// A server that names no state of its list answers in full each time,
/// and is never asked with a tag.
@Test func aServerWithoutTagsAnswersInFull() async throws {
    let client = ServerStub.client { _, request in
        #expect(request.value(forHTTPHeaderField: "If-None-Match") == nil)
        return ServerStub.Answer(body: list(3, title: "same"))
    }
    var tag: String?
    for _ in 0 ..< 3 {
        let answer = try await client.sessions(unless: tag)
        tag = answer.tag
        #expect(answer.sessions?.count == 3)
    }
    #expect(tag == nil)
}

/// The sessions of each project are counted in one pass, by the name
/// shown: a session that moves from one project to another changes both
/// counts though the total stays, and the order of the sessions changes
/// nothing (#1322).
@Test func sessionsAreCountedByProjectName() throws {
    func session(_ id: String, in project: String, on machine: String) throws -> SessionInfo {
        var s = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","status":"idle"}"#.utf8))
        s.projectName = project
        s.machine = machine
        return s
    }
    var fleet = try [
        session("1", in: "App", on: "a"), session("2", in: "App", on: "b"),
        session("3", in: "Lib", on: "a"), session("4", in: "", on: "b"),
    ]
    #expect(fleet.countsByProject() == ["App": 2, "Lib": 1, "": 1])
    #expect(fleet.reversed().countsByProject() == fleet.countsByProject())
    // a name no session has, as a project the catalog alone knows.
    #expect(fleet.countsByProject()["Docs", default: 0] == 0)

    fleet[1].projectName = "Lib"
    #expect(fleet.count == 4)
    #expect(fleet.countsByProject() == ["App": 1, "Lib": 2, "": 1])
    #expect([SessionInfo]().countsByProject().isEmpty)
}

/// A 304 nobody asked for is no list: it fails, as any answer that is
/// not the list does.
@Test func anUnaskedNotModifiedIsAnError() async {
    let client = ServerStub.client { _, _ in ServerStub.Answer(status: 304) }
    await #expect(throws: EvError.self) { try await client.sessions(unless: nil) }
}

/// A session preparing its volume is busy as one running a turn: one
/// rule for every count of running sessions, so a machine's card and the
/// summary tiles agree.
@Test func aProvisioningSessionIsAtWork() throws {
    func session(_ status: String) throws -> SessionInfo {
        try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"1","status":"\#(status)"}"#.utf8))
    }
    for status in ["running", "provisioning"] {
        #expect(try session(status).isAtWork, "\(status)")
    }
    for status in ["idle", "approval", "question", "closed", ""] {
        #expect(try !session(status).isAtWork, "\(status)")
    }
}
