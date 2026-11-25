@testable import EvKit
import Foundation
import Testing

/// A stop from a phone that does not control the session (#1567): on a
/// server that can, control is taken only with the stop of the turn the
/// phone saw, so a stale stop changes no controller; elsewhere the phone
/// claims, then stops, as before.
struct InterruptControlTests {
    private static func body(of request: URLRequest) -> String {
        if let data = request.httpBody {
            return String(bytes: data, encoding: .utf8) ?? ""
        }
        guard let stream = request.httpBodyStream else { return "" }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 1024)
        while stream.hasBytesAvailable {
            let n = stream.read(&buffer, maxLength: buffer.count)
            guard n > 0 else { break }
            data.append(buffer, count: n)
        }
        return String(bytes: data, encoding: .utf8) ?? ""
    }

    private static let notController = ServerStub.Answer(
        status: 409, body: Data(#"{"error":"another client controls this session","code":"not_controller"}"#.utf8)
    )

    private static func info(_ capabilities: [String]) -> ServerStub.Answer {
        let listed = capabilities.map { "\"\($0)\"" }.joined(separator: ",")
        return ServerStub.Answer(body: Data(#"{"api":\#(evAPIVersion),"name":"m","capabilities":[\#(listed)]}"#.utf8))
    }

    /// What the client asked, as "METHOD path body".
    private static func asked(_ client: EvClient) -> [String] {
        ServerStub.requests(of: client).map {
            "\($0.httpMethod ?? "") \($0.url?.path ?? "") \(body(of: $0))"
        }
    }

    @Test func aGuardedServerTakesControlOnlyWithTheStop() async throws {
        let client = ServerStub.client { n, _ in
            switch n {
            case 0: Self.notController
            case 1: Self.info([EvClient.interruptTakesControl])
            default: ServerStub.Answer(body: Data(#"{"seq":0}"#.utf8))
            }
        }
        try await client.commandClaiming("s", .interrupt(turn: "t1"))
        let asked = Self.asked(client)
        #expect(asked.count == 3)
        #expect(!asked.contains { $0.contains("control.claim") }, "no claim of its own")
        #expect(asked.last?.contains(#""take_control":true"#) == true)
        #expect(asked.last?.contains(#""turn":"t1""#) == true)
    }

    @Test func aStaleGuardedStopChangesNoController() async throws {
        let client = ServerStub.client { n, _ in
            switch n {
            case 0: Self.notController
            case 1: Self.info([EvClient.interruptTakesControl])
            default: ServerStub.Answer(
                    status: 409, body: Data(#"{"error":"the turn changed; reload before interrupting"}"#.utf8)
                )
            }
        }
        await #expect(throws: EvError.self) { try await client.commandClaiming("s", .interrupt(turn: "t1")) }
        #expect(!Self.asked(client).contains { $0.contains("control.claim") })
    }

    @Test func anOlderServerIsClaimedThenStopped() async throws {
        let client = ServerStub.client { n, _ in
            switch n {
            case 0: Self.notController
            case 1: Self.info([])
            default: ServerStub.Answer(body: Data(#"{"seq":0}"#.utf8))
            }
        }
        try await client.commandClaiming("s", .interrupt(turn: "t1"))
        let asked = Self.asked(client)
        #expect(asked.count == 4)
        #expect(asked[2].contains("control.claim"))
        #expect(!asked[3].contains("take_control"))
    }

    /// A gateway's error that carries the same code says nothing about
    /// whether the server ran the stop: nothing more is sent.
    @Test func aGatewayErrorIsNotARefusal() async throws {
        let client = ServerStub.client { _, _ in
            ServerStub.Answer(
                status: 502, body: Data(#"{"error":"bad gateway","code":"not_controller"}"#.utf8)
            )
        }
        await #expect(throws: EvError.self) { try await client.commandClaiming("s", .interrupt(turn: "t1")) }
        #expect(Self.asked(client).count == 1, "only the original request")
    }

    /// A stop sent with take_control and refused for control is not
    /// followed by a claim of its own.
    @Test func aRefusedGuardedStopIsNotFollowedByAClaim() async throws {
        let client = ServerStub.client { _, _ in Self.notController }
        await #expect(throws: EvError.self) {
            try await client.commandClaiming("s", .interrupt(turn: "t1", takeControl: true))
        }
        #expect(Self.asked(client).count == 1)
        #expect(!Self.asked(client).contains { $0.contains("control.claim") })
    }

    /// An answer and an approval decision from a phone that does not
    /// control the session (#1500): on a server that can, control comes
    /// only with the accepted decision, never as a claim of its own.
    @Test(arguments: [
        Command.answer(question: "q1", answers: [Reply(options: [0])]),
        Command.decide(approval: "a1", approved: true),
    ])
    func aGuardedServerTakesControlOnlyWithTheDecision(_ decision: Command) async throws {
        let client = ServerStub.client { n, _ in
            switch n {
            case 0: Self.notController
            case 1: Self.info([EvClient.decisionTakesControl])
            default: ServerStub.Answer(body: Data(#"{"seq":0}"#.utf8))
            }
        }
        try await client.commandClaiming("s", decision)
        let asked = Self.asked(client)
        #expect(asked.count == 3)
        #expect(!asked.contains { $0.contains("control.claim") }, "no claim of its own")
        #expect(asked.last?.contains(#""take_control":true"#) == true)
    }

    /// A stale decision the guarded server refuses moves no control.
    @Test func aStaleGuardedDecisionChangesNoController() async throws {
        let client = ServerStub.client { n, _ in
            switch n {
            case 0: Self.notController
            case 1: Self.info([EvClient.decisionTakesControl])
            default: ServerStub.Answer(
                    status: 409, body: Data(#"{"error":"answer for a question that does not wait"}"#.utf8)
                )
            }
        }
        await #expect(throws: EvError.self) {
            try await client.commandClaiming("s", .answer(question: "q1", answers: [Reply(options: [0])]))
        }
        #expect(!Self.asked(client).contains { $0.contains("control.claim") })
    }

    /// The interrupt's capability does not stand for the decision's, and a
    /// server without the decision's gets no claim: the refusal is the
    /// answer, and taking control is the person's to do.
    @Test(arguments: [[EvClient.interruptTakesControl], []])
    func aDecisionWithoutTheCapabilityIsNotClaimed(_ capabilities: [String]) async throws {
        let client = ServerStub.client { n, _ in
            switch n {
            case 0: Self.notController
            case 1: Self.info(capabilities)
            default: ServerStub.Answer(body: Data(#"{"seq":0}"#.utf8))
            }
        }
        await #expect(throws: EvError.self) {
            try await client.commandClaiming("s", .decide(approval: "a1", approved: false))
        }
        let asked = Self.asked(client)
        #expect(asked.count == 2, "the decision, then the server's capabilities: nothing more")
        #expect(!asked.contains { $0.contains("control.claim") })
    }

    /// A guarded decision refused because a delegated approval needs control
    /// taken first is not followed by a claim either.
    @Test func aRefusedDelegatedDecisionIsNotClaimed() async throws {
        let refusal = #"{"error":"take control explicitly before deciding a delegated approval","code":"conflict"}"#
        let client = ServerStub.client { n, _ in
            switch n {
            case 0: Self.notController
            case 1: Self.info([EvClient.decisionTakesControl])
            default: ServerStub.Answer(status: 409, body: Data(refusal.utf8))
            }
        }
        let error = await #expect(throws: EvError.self) {
            try await client.commandClaiming("s", .decide(approval: "a1", approved: true))
        }
        #expect(error?.refusesControl == true, "said as control to take, for the person")
        #expect(!Self.asked(client).contains { $0.contains("control.claim") })
    }
}
