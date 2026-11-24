@testable import ev
import EvKit
import Foundation
import os
import Testing

/// A machine removed while its kept logs are still being deleted, and
/// paired again at the same address before that is done: the new pairing
/// is listed only once the old one's logs are gone, so the deletion
/// cannot take a log the new pairing kept. Held: the deletion, waiting
/// on a log being read (#1422).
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
    let model = AppModel(store: store, defaults: defaults, environment: [:]) { base in
        entered.withLock { $0 = true }
        for await _ in released {
            break
        }
        await log.forget(base: base)
    }
    while model.restoring {
        await Task.yield()
    }

    let removal = Task { try await model.remove(url) }
    while !entered.withLock(\.self) {
        await Task.yield()
    }
    let pairing = Task { try await model.keep(Endpoint(baseURL: url, token: "token-b")) }
    while !store.changes.contains("write \(url.absoluteString)") {
        await Task.yield()
    }
    // the turns the pairing needs to be listed, were it not held.
    for _ in 0 ..< 100 where model.endpoints.isEmpty {
        await Task.yield()
    }
    let listedWhileHeld = !model.endpoints.isEmpty
    // a pairing that is listed opens its sessions and keeps their logs.
    let key = EventLog.key(base: url, session: "s")
    let record = Data(#"{"seq":1,"type":"turn.start","turn_start":{"id":"t1"}}"#.utf8)
    if listedWhileHeld {
        log.keep(key, [(1, record)], in: log.kept(key).generation)
    }
    release.yield()
    try await removal.value
    try await pairing.value
    if !listedWhileHeld {
        log.keep(key, [(1, record)], in: log.kept(key).generation)
    }

    #expect(!listedWhileHeld)
    #expect(model.endpoints.map(\.baseURL) == [url])
    #expect(log.kept(key).cursor == 1)
}
