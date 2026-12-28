@testable import AssistantKit
import Foundation
import Testing

@Test func `socket follows the daemon state directory`() {
    #expect(SocketHTTP.socketPath(environment: ["EV_STATE": "/tmp/ev-test"]) == "/tmp/ev-test/ev.sock")
    #expect(SocketHTTP
        .socketPath(environment: ["HOME": "/Users/me", "EV_STATE": ""]) == "/Users/me/.local/state/ev/ev.sock")
}

@Test func `missing socket reports a connection failure`() async {
    let client = SocketHTTP(socket: "/tmp/\(UUID().uuidString)/missing.sock")
    do {
        _ = try await client.request("/v1/info")
        Issue.record("connected without a local socket")
    } catch DaemonError.unavailable {
        // expected
    } catch {
        Issue.record(error)
    }
}
