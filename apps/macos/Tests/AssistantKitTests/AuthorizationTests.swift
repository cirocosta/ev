@testable import AssistantKit
import EvKit
import Foundation
import Testing

/// No network or filesystem. Record every request after the owner check.
actor ScriptedHTTP: LocalTransport {
    let client = "test"
    let socket: String
    let domain: DaemonInfo.Owner
    let api: Int
    let profiles: Data?
    var replies: [Result<Data, DaemonError>]
    private(set) var calls: [String] = []
    private(set) var bodies: [Data] = []

    init(
        on domain: DaemonInfo.Owner,
        _ replies: [Result<Data, DaemonError>] = [],
        api: Int = evAPIVersion,
        profiles: Data? = nil,
        socket: String = "unused",
    ) {
        self.domain = domain
        self.api = api
        self.profiles = profiles
        self.replies = replies
        self.socket = socket
    }

    func request(
        _ path: String, method: String, body: Data, consume _: SocketHTTP.Consumer?,
    ) async throws -> Data {
        if method == "GET", path == "/v1/info" {
            let info = """
            {"api":\(api),"build":"test","capabilities":["assistant-v1","session-inputs-v3","session-labels-v2"],
             "owner_domain":{"server_id":"\(domain.server)","account_id":"\(domain.account)"}}
            """
            return Data(info.utf8)
        }
        calls.append("\(method) \(path)")
        bodies.append(body)
        // The catalog and session list load concurrently in either order.
        if method == "GET", path == "/v1/assistants", let profiles {
            return profiles
        }
        guard !replies.isEmpty else {
            Issue.record("unexpected request")
            throw DaemonError.invalid("Unexpected request.")
        }
        return try replies.removeFirst().get()
    }
}

private let profile = Profile(id: newID(), name: "Testing", instructions: "Before", project: nil, revision: "v1")

@Test(arguments: [evAPIVersion - 1, evAPIVersion + 1])
func `a mismatched server stops discovery before the catalog requests`(server: Int) async {
    let script = ScriptedHTTP(on: SampleChapter().domain, api: server)
    let issue = DaemonError.invalid("The server uses API \(server). This app needs API \(evAPIVersion).")
    await #expect(throws: issue) { try await Daemon(http: script).catalog() }
    #expect(await script.calls.isEmpty)
}

@Test func `viewing the catalog never opens an assistant`() async throws {
    let server = CatalogServer()
    let catalog = try await Daemon(http: server).catalog()
    #expect(catalog.items.count == 2)
    #expect(await server.received == [nil])
    let script = ScriptedHTTP(on: server.first.domain)
    let id = ConversationID.session(id: newID(), incarnation: newID())
    await #expect(throws: DaemonError.self) { try await Daemon(http: script).open(id, on: server.first.domain) }
    #expect(await script.calls.isEmpty)
}

@Test func `changing the server or account blocks mutations`() async {
    let old = SampleChapter().domain
    for next in [
        DaemonInfo.Owner(server: newID(), account: old.account),
        DaemonInfo.Owner(server: old.server, account: newID()),
    ] {
        let script = ScriptedHTTP(on: next)
        let daemon = Daemon(http: script)
        await #expect(throws: DaemonError.self) { try await daemon.open(.primary, on: old) }
        await #expect(throws: DaemonError.self) { try await daemon.rename(profile, to: "Other", on: old) }
        await #expect(throws: DaemonError.self) { try await daemon.save(profile, instructions: "Other", on: old) }
        let request = NewAssistant(name: "Other", project: nil, instructions: "")
        await #expect(throws: DaemonError.self) { try await daemon.create(request, on: old) }
        #expect(await script.calls.isEmpty)
    }
}

@Test func `refused or uncertain edits are never retried`() async throws {
    let domain = SampleChapter().domain
    let unchanged = """
    {"id":"\(profile.id)","name":"Testing","revision":"v1","instructions":"Before","labels":[]}
    """
    let outcomes: [Result<Data, DaemonError>] = [
        .failure(.refused(status: 403, code: "forbidden", reason: nil, message: "Denied")),
        .failure(.refused(status: 409, code: "conflict", reason: "assistant_revision_mismatch", message: "Stale")),
        .failure(.unavailable("Reply lost")),
        .success(Data("{}".utf8)),
        .success(Data(unchanged.utf8)),
        .success(Data(unchanged.replacingOccurrences(of: "Before", with: "After").utf8)),
    ]
    for outcome in outcomes {
        let script = ScriptedHTTP(on: domain, [outcome])
        let daemon = Daemon(http: script)
        await #expect(throws: (any Error).self) {
            try await daemon.save(profile, instructions: "After", on: domain)
        }
        #expect(await script.calls == ["PUT /v1/assistants/\(profile.id)/instructions"])
        let request = await script.bodies.first
        let fields = try JSONDecoder().decode([String: String].self, from: #require(request))
        #expect(fields == ["revision": "v1", "instructions": "After"])
    }
}
