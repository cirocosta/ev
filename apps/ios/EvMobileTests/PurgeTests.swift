@testable import ev
import EvKit
import Foundation
import os
import Testing

/// A machine removed while its kept logs are still being deleted, and
/// paired again at the same address before that is done: the new pairing
/// is listed at once, as its logs are named apart from the old one's,
/// and the deletion takes none of them. Held: the deletion, waiting on a
/// log being read (#1422, #1904).
@MainActor
@Test
func aMachinePairedAgainKeepsItsOwnLogs() async throws {
    let url = try #require(URL(string: "http://a.test:7448"))
    let defaults = try #require(UserDefaults(suiteName: "purge-\(UUID())"))
    defaults.set([url.absoluteString], forKey: "servers")
    let store = Credentials()
    store.items[url.absoluteString] = "token-a"
    let log = EventLog(directory: FileManager.default.temporaryDirectory.appending(path: "purge-\(UUID())"))
    let entered = OSAllocatedUnfairLock(initialState: false)
    let (released, release) = AsyncStream<Void>.makeStream()
    let model = AppModel(store: store, defaults: defaults, environment: [:]) { base, pairing in
        entered.withLock { $0 = true }
        for await _ in released {
            break
        }
        await log.forget(base: base, pairing: pairing)
    }
    while model.restoring {
        await Task.yield()
    }
    let old = try #require(model.endpoints.first?.pairing)
    let record = Data(#"{"seq":1,"type":"turn.start","turn_start":{"id":"t1"}}"#.utf8)
    let oldKey = EventLog.key(base: url, pairing: old, session: "s")
    log.keep(oldKey, [(1, record)], in: log.kept(oldKey).generation)

    let removal = Task { try await model.remove(url) }
    while !entered.withLock(\.self) {
        await Task.yield()
    }
    let pairing = Task { try await model.keep(Endpoint(baseURL: url, token: "token-b")) }
    try await pairing.value
    #expect(model.endpoints.map(\.baseURL) == [url], "listed while the old purge is held")
    // a pairing that is listed opens its sessions and keeps their logs.
    let new = try #require(model.endpoints.first?.pairing)
    #expect(new != old)
    let key = EventLog.key(base: url, pairing: new, session: "s")
    log.keep(key, [(1, record)], in: log.kept(key).generation)
    release.yield()
    try await removal.value

    #expect(log.kept(key).cursor == 1)
    #expect(log.kept(oldKey).cursor == 0)
}

/// A machine paired again at the same address retires what the earlier
/// pairing kept: its logs are deleted, off the main actor, and the new
/// pairing is listed without waiting for that (#1904).
@MainActor
@Test
func pairingAgainPurgesTheEarlierPairingsLogs() async throws {
    let url = try #require(URL(string: "http://a.test:7448"))
    let defaults = try #require(UserDefaults(suiteName: "purge-\(UUID())"))
    let purged = OSAllocatedUnfairLock(initialState: [String]())
    let (released, release) = AsyncStream<Void>.makeStream()
    let model = AppModel(store: Credentials(), defaults: defaults, environment: [:]) { _, pairing in
        for await _ in released {
            break
        }
        purged.withLock { $0.append(pairing) }
    }
    try await model.keep(Endpoint(baseURL: url, token: "token"))
    let first = try #require(model.endpoints.first?.pairing)
    // listed with the purge of the first still held.
    try await model.keep(Endpoint(baseURL: url, token: "token"))
    let second = try #require(model.endpoints.first?.pairing)
    #expect(second != first)
    release.yield()
    for _ in 0 ..< 1000 where purged.withLock(\.isEmpty) {
        await Task.yield()
    }
    #expect(purged.withLock(\.self) == [first])
}
