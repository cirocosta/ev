@testable import AssistantKit
import Foundation
import Testing

private func refusal(_ status: Int) -> DaemonError {
    .refused(status: status, code: "test", reason: nil, message: "HTTP \(status)")
}

@Test(arguments: [410, 500, 503])
func `attach retries a transient response, then stops on a missing chapter`(_ status: Int) async throws {
    let s = SampleChapter()
    let transport = ScriptedHTTP(on: s.domain, [.failure(refusal(status)), .failure(refusal(404))])
    let stream = try Daemon(http: transport).follow(domain: s.domain, chapter: s.chapter())
    await #expect(throws: refusal(404)) {
        for try await _ in stream {}
    }
    let get = "GET /v1/sessions/\(s.id)/events?after=0&view=compact"
    #expect(await transport.calls == [get, get])
}

@Test(arguments: [401, 403, 404, 409])
func `do not loop on access, identity or permanent errors`(_ status: Int) async throws {
    let s = SampleChapter()
    let transport = ScriptedHTTP(on: s.domain, [.failure(refusal(status))])
    let stream = try Daemon(http: transport).follow(domain: s.domain, chapter: s.chapter())
    await #expect(throws: refusal(status)) {
        for try await _ in stream {}
    }
    #expect(await transport.calls.count == 1)
}

private actor InterruptedStream: LocalTransport {
    let sample = SampleChapter()
    let socket = "unused"
    let client = "test"
    private(set) var requests: [String] = []

    func request(_ path: String, method: String, body: Data, consume: SocketHTTP.Consumer?) async throws -> Data {
        if path == "/v1/info" {
            return try await ScriptedHTTP(on: sample.domain)
                .request(path, method: method, body: body, consume: consume)
        }
        requests.append(path)
        switch requests.count {
        case 1:
            let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"Last line"}}"#
            try consume?(sample.log, sample.line([sample.start, sample.live, message].joined(separator: "\n")))
            throw DaemonError.unavailable("disconnected")
        case 2:
            try consume?(sample.log, sample.line(#"{"seq":3,"type":"close","close":{}}"#))
            return Data()
        default:
            throw DaemonError.invalid("unexpected request")
        }
    }
}

@Test func `reconnecting retains the last frame and resumes at the durable cursor`() async throws {
    let http = InterruptedStream()
    let s = http.sample
    let stream = try Daemon(http: http).follow(domain: s.domain, chapter: s.chapter())
    var offline: Conversation?
    var end: Conversation?
    for try await update in stream {
        switch update {
        case let .conversation(view): end = view
        case let .reconnecting(snapshot): offline = snapshot
        }
    }
    #expect(offline?.cursor == 2)
    #expect(offline?.rows.count == 1)
    #expect(end?.cursor == 3)
    #expect(end?.closed == true)
    #expect(end?.rows.count == 1)
    let prefix = "/v1/sessions/\(s.id)/events?after="
    #expect(await http.requests == [prefix + "0&view=compact", prefix + "2&view=compact"])
}
