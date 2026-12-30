@testable import EvKit
import Foundation
import Testing

/// A network of made-up machines: what each port answers to each route,
/// and every request that was sent to it.
private final class Wire: @unchecked Sendable {
    enum Reply {
        case ok(String)
        case status(Int, String)
        /// Never answers; ends only when the request is canceled.
        case hang
    }

    private let lock = NSLock()
    private var sent: [URLRequest] = []
    private var stopped = 0
    private let replies: [String: Reply]

    /// Keyed by `<port><path>`, such as `7449/v1/info`.
    init(_ replies: [String: Reply]) {
        self.replies = replies
    }

    var requests: [URLRequest] {
        lock.withLock { sent }
    }

    /// How many hung requests were canceled.
    var canceled: Int {
        lock.withLock { stopped }
    }

    func send(_ request: URLRequest) async throws -> (Data, URLResponse) {
        lock.withLock { sent.append(request) }
        let url = try #require(request.url)
        let key = "\(url.port ?? 0)\(url.path)"
        func response(_ status: Int) -> URLResponse {
            HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        }
        switch replies[key] {
        case let .ok(body):
            return (Data(body.utf8), response(200))
        case let .status(status, body):
            return (Data(body.utf8), response(status))
        case .hang:
            do {
                try await Task.sleep(for: .seconds(3600))
            } catch {
                lock.withLock { stopped += 1 }
                throw error
            }
            throw URLError(.timedOut)
        case nil:
            throw URLError(.cannotConnectToHost)
        }
    }
}

private let info = Wire.Reply.ok(#"{"api":12,"build":"b","name":"xps"}"#)
private let refused = Wire.Reply.status(401, #"{"error":"missing or wrong token","code":"unauthorized"}"#)
private let ports = Address.candidates("xps")

private func port(_ n: Int) -> URL {
    URL(string: "http://xps:\(n)")!
}

/// A bare name is searched for without credentials: no request of the
/// search carries an Authorization header, and each carries the search's
/// own deadline.
@Test func aSearchSendsNoCredentials() async {
    let wire = Wire(["7449/v1/info": info, "7449/v1/sessions": .ok("[]")])
    let outcome = await Discovery.search(ports, within: .seconds(5), transport: wire.send)
    #expect(outcome == .found(port(7449)))
    #expect(wire.requests.count >= 11)
    for request in wire.requests {
        #expect(request.value(forHTTPHeaderField: "Authorization") == nil)
        #expect(request.timeoutInterval == 5)
    }
}

@Test(arguments: [evAPIVersion - 1, evAPIVersion + 1], [false, true])
func mismatchedServerStopsAtInfo(api: Int, listing: Bool) async {
    let wire = Wire(["7449/v1/info": .ok(#"{"api":\#(api),"name":"private-name"}"#)])
    let outcome = await Discovery.search(ports, within: .seconds(5), listing: listing, transport: wire.send)
    #expect(outcome == .unusable(port(7449), reason: EvError.incompatible(api).message))
    #expect(wire.requests.count == ports.count)
    for request in wire.requests {
        #expect(request.httpMethod == "GET")
        #expect(request.url?.path == "/v1/info")
        #expect(request.value(forHTTPHeaderField: "Authorization") == nil)
    }
}

/// A port that answers as ev but whose sessions cannot be read does not
/// win over one where both work, whichever answers first.
@Test func aMachineWhoseSessionsFailIsNotPreferred() async {
    let wire = Wire([
        "7448/v1/info": info, "7448/v1/sessions": .status(500, "{}"),
        "7450/v1/info": info, "7450/v1/sessions": .ok("[]"),
    ])
    #expect(await Discovery.search(ports, within: .seconds(5), transport: wire.send) == .found(port(7450)))

    // alone, it is named with what went wrong, not connected to.
    let alone = Wire(["7448/v1/info": info, "7448/v1/sessions": .status(500, "{}")])
    guard case let .unusable(url, _) = await Discovery.search(ports, within: .seconds(5), transport: alone.send)
    else {
        Issue.record("expected the machine to be named as unusable")
        return
    }
    #expect(url == port(7448))
}

/// A server that asks for a token is named at its exact address, whether
/// it refuses at once or only its sessions; nothing is sent there again.
@Test func aMachineThatWantsATokenIsNamedAtItsAddress() async {
    let atInfo = Wire(["7451/v1/info": refused])
    #expect(await Discovery.search(ports, within: .seconds(5), transport: atInfo.send) == .needsToken(port(7451)))
    #expect(atInfo.requests.count == 10)

    let atSessions = Wire(["7452/v1/info": info, "7452/v1/sessions": refused])
    #expect(await Discovery.search(ports, within: .seconds(5), transport: atSessions.send) == .needsToken(port(7452)))

    // a 401 of something that is not ev is not a machine to give a token to.
    let stranger = Wire(["7448/v1/info": .status(401, "<html>")])
    #expect(await Discovery.search(ports, within: .seconds(5), transport: stranger.send) == .noMatch)
}

/// A port that never answers ends the search at its deadline: the hung
/// requests are canceled, and nothing more is sent after.
@Test func aSearchStopsAtItsDeadline() async throws {
    let wire = Wire(Dictionary(uniqueKeysWithValues: Address.ports.map { ("\($0)/v1/info", Wire.Reply.hang) }))
    let clock = ContinuousClock()
    let began = clock.now
    let outcome = await Discovery.search(ports, within: .milliseconds(200), transport: wire.send)
    #expect(outcome == .deadline)
    #expect(clock.now - began < .seconds(2))
    #expect(wire.canceled == 10)
    try await Task.sleep(for: .milliseconds(100))
    #expect(wire.requests.count == 10)

    // one that asks for a token is still named when the rest hang.
    var replies = Dictionary(uniqueKeysWithValues: Address.ports.map { ("\($0)/v1/info", Wire.Reply.hang) })
    replies["7453/v1/info"] = refused
    let mixed = Wire(replies)
    #expect(await Discovery.search(ports, within: .milliseconds(200), transport: mixed.send)
        == .needsToken(port(7453)))
}

/// A search whose page closed says so, whatever arrives after.
@Test func aCanceledSearchFindsNothing() async {
    let wire = Wire(Dictionary(uniqueKeysWithValues: Address.ports.map { ("\($0)/v1/info", Wire.Reply.hang) }))
    let search = Task { await Discovery.search(ports, within: .seconds(30), transport: wire.send) }
    while wire.requests.count < 10 {
        await Task.yield()
    }
    search.cancel()
    #expect(await search.value == .canceled)
    #expect(wire.canceled == 10)
}

/// A machine that turned up by itself is only offered, not chosen: it is
/// asked what it is and whether it lets this device in, and its session
/// list, which can be large, is read only once a person adds it.
@Test func anOfferIsProbedWithoutItsSessions() async {
    let catalog = "[" + (0 ..< 2000).map { #"{"id":"s\#($0)","status":"idle"}"# }.joined(separator: ",") + "]"
    let wire = Wire([
        "7448/v1/info": info, "7448/v1/sessions": .ok(catalog),
        "7449/v1/info": info, "7449/v1/sessions": .ok(catalog),
        "7450/v1/info": info, "7450/v1/sessions": .ok(catalog),
    ])
    for n in 7448 ... 7450 {
        let outcome = await Discovery.search([port(n)], within: .seconds(5), listing: false, transport: wire.send)
        #expect(outcome == .found(port(n)))
    }
    #expect(wire.requests.map { $0.url?.path } == Array(repeating: "/v1/info", count: 3))

    // the info alone tells a machine that asks for a token.
    let locked = Wire(["7451/v1/info": refused])
    #expect(await Discovery.search([port(7451)], within: .seconds(5), listing: false, transport: locked.send)
        == .needsToken(port(7451)))

    // a typed name is kept as the search found it, so it is read whole.
    let typed = Wire(["7448/v1/info": info, "7448/v1/sessions": .ok(catalog)])
    #expect(await Discovery.search([port(7448)], within: .seconds(5), transport: typed.send) == .found(port(7448)))
    #expect(typed.requests.map { $0.url?.path } == ["/v1/info", "/v1/sessions"])
}

/// An address with a port, as a pairing code gives, is itself: there is
/// nothing to search, so its token goes to that address and no other.
@Test func aPairingCodeIsAnExactAddress() throws {
    let link = try #require(URL(string: "ev://connect?url=http://100.64.0.7:7450&token=secret"))
    let pairing = try #require(Pairing(link: link))
    #expect(Address.candidates(pairing.url.absoluteString) == [pairing.url])
    #expect(Discovery.isSearch(Address.candidates(pairing.url.absoluteString)) == false)
    #expect(Discovery.isSearch(ports))
    let client = EvClient(
        endpoint: Endpoint(baseURL: pairing.url, token: pairing.token), clientName: "test",
        configuration: .ephemeral
    )
    let request = client.request("/v1/info")
    #expect(request.url?.absoluteString == "http://100.64.0.7:7450/v1/info")
    #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer secret")
}
