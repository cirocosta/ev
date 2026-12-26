@testable import ev
@testable import EvKit
import Foundation
import Testing

final class WaitingFeedStub: URLProtocol, @unchecked Sendable {
    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {}
    override func stopLoading() {}
}

/// A session started on A whose page is still open when A is paired
/// again under another token (#1691): the page is made again with the
/// new client, and that page resumes. It sends the start's message no
/// second time and opens no room by itself. Pairing B leaves A's page.
@MainActor
struct StartedPairingTests {
    private let a = URL(string: "http://a.test:7448")!
    private let b = URL(string: "http://b.test:7448")!
    private let directory = FileManager.default.temporaryDirectory.appending(path: "started-\(UUID().uuidString)")

    @MainActor
    private final class Count {
        var submits = 0
    }

    /// The submissions of a model made as the Started page makes it, on
    /// `endpoint`, once the page follows it.
    private func submissions(_ started: Started, on endpoint: Endpoint, wait: Bool) async -> Int {
        let count = Count()
        let once = started.opening(on: endpoint)
        let firsts = FirstInputs(directory: directory)
        if !once.input.isEmpty, !once.message.isEmpty {
            try? await firsts.keep(
                FirstInput(id: once.input, text: once.message),
                for: started.ref,
                pairing: endpoint.pairing
            )
        }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [WaitingFeedStub.self]
        let model = SessionModel(
            client: EvClient(endpoint: endpoint, clientName: "started", configuration: configuration),
            id: started.ref.id, info: fixtureInfo(id: started.ref.id), first: once.message,
            firstID: once.input, fresh: once.live, firsts: firsts,
            submit: { command in
                if case .submitGuarded = command {
                    count.submits += 1
                }
            }
        )
        model.supportsSessionInputs = true
        let follow = Task { await model.follow() }
        let deadline = ContinuousClock.now + .seconds(wait ? 3 : 1)
        while ContinuousClock.now < deadline, !(wait && count.submits > 0) {
            try? await Task.sleep(for: .milliseconds(10))
        }
        follow.cancel()
        await follow.value
        return count.submits
    }

    @Test func aReplacedPairingResumesWithoutSendingOrListening() async {
        let (old, new) = (Endpoint(baseURL: a, token: "old"), Endpoint(baseURL: a, token: "new"))
        let ref = SessionRef(server: a, id: "s1")
        let typed = Started(ref: ref, message: "fix the archive race", input: "in-1", pairing: old)
        let spoken = Started(ref: ref, message: "", live: true, pairing: old)

        // the pairing that started it sends once and opens its room.
        #expect(await submissions(typed, on: old, wait: true) == 1)
        #expect(spoken.opening(on: old).live)

        #expect(await submissions(typed, on: new, wait: false) == 0, "the replacement sent the start again")
        #expect(!spoken.opening(on: new).live, "the replacement opened Live by itself")
        #expect(typed.opening(on: new).message.isEmpty)
    }

    /// Pairing B changes nothing of A's: its client, and so the page made
    /// with it, stays, with the start already sent.
    @Test func pairingAnotherMachineKeepsTheStartedPage() {
        let old = Endpoint(baseURL: a, token: "old")
        let model = SessionsModel(clients: [EvClient(endpoint: old)], fetch: Lists().fetch)
        let kept = model.client(for: a)
        model.reconcile([EvClient(endpoint: old), EvClient(endpoint: Endpoint(baseURL: b, token: ""))])
        #expect(model.client(for: a) === kept, "pairing B made A's page again")
        #expect(model.client(for: a)?.endpoint == old)
    }
}
