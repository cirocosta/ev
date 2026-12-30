@testable import AssistantKit
import Foundation
import Testing

private let original = Profile(id: newID(), name: "Notes", instructions: "Before", project: nil, revision: "v1")

@Test func `profile names allow joiners and reject control scalars`() {
    #expect(Profile.validName("گزارش\u{200C}ها"))
    #expect(Profile.validName("Notes\u{200D}QA"))
    #expect(Profile.validName(String(repeating: "é", count: 64)))
    #expect(!Profile.validName(String(repeating: "é", count: 65)))
    #expect(!Profile.validName(" \t "))
    #expect(!Profile.validName("Build\nLogs"))
    #expect(!Profile.validName("Build\u{0080}Logs"))
}

private func config(_ profile: Profile) -> Data {
    Data("""
    {"id":"\(profile.id)","name":"\(profile.name)","instructions":"\(profile.instructions)",
     "revision":"\(profile.revision)","labels":[]}
    """.utf8)
}

private func list(_ profile: Profile) -> Data {
    profileCatalog(Data(#"[{"config":"#.utf8) + config(profile) + Data("}]".utf8))
}

@Test func `an explicit create retry after an empty catalog keeps the same request`() async throws {
    let owner = SampleChapter().domain
    let request = ProfileWrite.create(NewAssistant(name: "Notes", project: nil, instructions: "Before"))
    let saved = Profile(id: request.id, name: "Notes", instructions: "Before", project: nil, revision: "v1")
    let script = ScriptedHTTP(on: owner, [
        .failure(.unavailable("reply lost")), .success(profileCatalog()),
        .success(config(saved)), .success(list(saved)),
    ])
    let daemon = Daemon(http: script)
    await #expect(throws: DaemonError.self) { try await request.submit(via: daemon, on: owner) }
    #expect(try await request.check(via: daemon, on: owner) == .retry)
    #expect(try await request.submit(via: daemon, on: owner) == saved)
    #expect(try await request.check(via: daemon, on: owner) == .present(saved))
    #expect(await script.calls == [
        "POST /v1/assistants", "GET /v1/assistants", "POST /v1/assistants", "GET /v1/assistants",
    ])
    let writes = try await script.bodies.filter { !$0.isEmpty }.map {
        try #require(try JSONSerialization.jsonObject(with: $0) as? NSDictionary)
    }
    #expect(writes.count == 2)
    #expect(writes.first == writes.last)
    #expect(writes.first?["id"] as? String == request.id)
}

@Test func `check a lost edit against the current value before offering another write`() async throws {
    let owner = SampleChapter().domain
    let latest = Profile(id: original.id, name: "Daily", instructions: "New", project: nil, revision: "v2")
    let script = ScriptedHTTP(
        on: owner,
        [.success(list(original))] + Array(repeating: .success(list(latest)), count: 3),
    )
    let daemon = Daemon(http: script)
    let edit = ProfileWrite.instructions(original, "Mine")
    #expect(try await edit.check(via: daemon, on: owner) == .retry)
    #expect(try await edit.check(via: daemon, on: owner) == .changed(latest))
    let rename = ProfileWrite.rename(original, "Daily")
    #expect(try await rename.check(via: daemon, on: owner) == .present(latest))
    let matched = ProfileWrite.instructions(original, "New")
    #expect(try await matched.check(via: daemon, on: owner) == .present(latest))
    #expect(await script.calls == Array(repeating: "GET /v1/assistants", count: 4))
}

@Test func `a missing profile or wrong account cannot rebase an edit`() async {
    let owner = SampleChapter().domain
    let script = ScriptedHTTP(on: owner, [.success(profileCatalog())])
    let daemon = Daemon(http: script)
    let edit = ProfileWrite.rename(original, "New")
    await #expect(throws: DaemonError.self) { try await edit.check(via: daemon, on: SampleChapter().domain) }
    await #expect(throws: DaemonError.self) { try await edit.check(via: daemon, on: owner) }
    #expect(await script.calls == ["GET /v1/assistants"])
}
