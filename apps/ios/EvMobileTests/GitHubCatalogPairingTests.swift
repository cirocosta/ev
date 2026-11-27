@testable import ev
import EvKit
import Foundation
import Testing

@MainActor
@Test
func changingOnePairingDoesNotReadTheOtherCatalogAgain() async throws {
    let first = try #require(URL(string: "http://first.test:7448"))
    let second = try #require(URL(string: "http://second.test:7448"))
    let a = EvClient(endpoint: Endpoint(baseURL: first, token: "fixture-a"))
    let b = EvClient(endpoint: Endpoint(baseURL: second, token: "fixture-b"))
    let newB = EvClient(endpoint: Endpoint(baseURL: second, token: "new-fixture-b"))
    let reads = CatalogReads()
    let catalog = GitHubCatalog(refreshAfter: .zero) { await reads.repositories(from: $0) }
    let machineA = Machine(client: a)
    let machineB = Machine(client: b)
    let replacement = Machine(client: newB)

    await catalog.load([machineA])
    await catalog.load([machineA, machineB])
    #expect(await reads.byOwner == [first: 1, second: 1])

    await catalog.load([machineA, replacement])
    #expect(await reads.byOwner == [first: 1, second: 2])

    await catalog.load([machineA])
    #expect(await reads.byOwner == [first: 1, second: 2])
    #expect(catalog.found[second] == nil)

    await catalog.load([machineA])
    #expect(await reads.byOwner == [first: 2, second: 2], "an unchanged library visit may refresh an expired catalog")
    #expect(catalog.found[first]?.count == 1)
}

private actor CatalogReads {
    private(set) var byOwner: [URL: Int] = [:]

    func repositories(from client: EvClient) -> [GitHub.Repository] {
        let owner = client.endpoint.baseURL
        byOwner[owner, default: 0] += 1
        return [GitHub.Repository(owner: "fixture", name: "project")]
    }
}

@MainActor
@Test
func addingAPairingKeepsTheOtherReadInFlight() async throws {
    let first = try #require(URL(string: "http://first.test:7448"))
    let second = try #require(URL(string: "http://second.test:7448"))
    let a = Machine(client: EvClient(endpoint: Endpoint(baseURL: first, token: "original")))
    let b = Machine(client: EvClient(endpoint: Endpoint(baseURL: second, token: "added")))
    let reads = HeldCatalogReads(held: ["original"])
    let catalog = GitHubCatalog(refreshAfter: .zero) { await reads.get($0) }

    let original = Task { await catalog.load([a]) }
    await reads.waitForStart("original")
    original.cancel()
    let adding = Task { await catalog.load([a, b]) }
    await reads.waitForStart("added")
    await reads.release("original")
    await original.value
    await adding.value

    #expect(await reads.counts == ["original": 1, "added": 1])
    #expect(catalog.found[first]?.first?.name == "original")
    #expect(catalog.found[second]?.first?.name == "added")
}

@MainActor
@Test
func replacingAPairingIgnoresItsLateResponse() async throws {
    let owner = try #require(URL(string: "http://owner.test:7448"))
    let a = Machine(client: EvClient(endpoint: Endpoint(baseURL: owner, token: "original")))
    let b = Machine(client: EvClient(endpoint: Endpoint(baseURL: owner, token: "replacement")))
    let reads = HeldCatalogReads(held: ["original"])
    let catalog = GitHubCatalog { await reads.get($0) }

    let original = Task { await catalog.load([a]) }
    await reads.waitForStart("original")
    await catalog.load([b])
    #expect(catalog.found[owner]?.first?.name == "replacement")

    await reads.release("original")
    await original.value
    #expect(await reads.counts == ["original": 1, "replacement": 1])
    #expect(catalog.found[owner]?.first?.name == "replacement")
}

private actor HeldCatalogReads {
    private var held: Set<String>
    private(set) var counts: [String: Int] = [:]
    private var starting: [String: [CheckedContinuation<Void, Never>]] = [:]
    private var completing: [String: [CheckedContinuation<Void, Never>]] = [:]

    init(held: Set<String>) {
        self.held = held
    }

    func get(_ client: EvClient) async -> [GitHub.Repository] {
        let token = client.endpoint.token
        counts[token, default: 0] += 1
        starting.removeValue(forKey: token)?.forEach { $0.resume() }
        if held.contains(token) {
            await withCheckedContinuation { completing[token, default: []].append($0) }
        }
        return [GitHub.Repository(owner: "fixture", name: token)]
    }

    func waitForStart(_ token: String) async {
        guard counts[token] == nil else { return }
        await withCheckedContinuation { starting[token, default: []].append($0) }
    }

    func release(_ token: String) {
        held.remove(token)
        completing.removeValue(forKey: token)?.forEach { $0.resume() }
    }
}
