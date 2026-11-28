@testable import ev
import EvKit
import Foundation
import os
import Testing

/// Credentials in memory, with every write and delete recorded; an
/// account in `unreadable` fails to read, as a locked keychain does.
/// Called from the vault, off the main actor, so it guards what it holds.
final class Credentials: CredentialStore {
    struct Refused: Error {}

    private struct Held {
        var items: [String: String] = [:]
        var unreadable: Set<String> = []
        var failing: Set<String> = []
        var changes: [String] = []
    }

    private let held = OSAllocatedUnfairLock(initialState: Held())
    /// While set, a read does not return: a keychain slow to answer.
    private let gate = OSAllocatedUnfairLock<DispatchSemaphore?>(initialState: nil)

    var items: [String: String] {
        get { held.withLock(\.items) }
        set { held.withLock { $0.items = newValue } }
    }

    var unreadable: Set<String> {
        get { held.withLock(\.unreadable) }
        set { held.withLock { $0.unreadable = newValue } }
    }

    var failing: Set<String> {
        get { held.withLock(\.failing) }
        set { held.withLock { $0.failing = newValue } }
    }

    var changes: [String] {
        held.withLock(\.changes)
    }

    /// Holds every read from now until `release`.
    func hold() {
        gate.withLock { $0 = DispatchSemaphore(value: 0) }
    }

    func release() {
        gate.withLock { $0?.signal() }
    }

    func read(account: String) throws -> String? {
        if let gate = gate.withLock({ $0 }) {
            gate.wait()
            gate.signal()
        }
        return try held.withLock {
            if $0.unreadable.contains(account) {
                throw Refused()
            }
            return $0.items[account]
        }
    }

    func write(_ token: String, account: String) throws {
        try held.withLock {
            $0.changes.append("write \(account)")
            if $0.failing.contains(account) {
                throw Refused()
            }
            $0.items[account] = token
        }
    }

    func delete(account: String) throws {
        try held.withLock {
            $0.changes.append("delete \(account)")
            if $0.failing.contains(account) {
                throw Refused()
            }
            $0.items[account] = nil
        }
    }
}

@MainActor
private func restored(_ model: AppModel) async {
    while model.restoring {
        await Task.yield()
    }
}

/// Pairing changes one endpoint at a time: an unreadable credential for
/// A is never mistaken for an empty one, so adding B leaves A alone.
@MainActor
@Test
func addingAMachineLeavesTheOthersCredentialsAlone() async throws {
    let a = "http://a.test:7448"
    let b = try #require(URL(string: "http://b.test:7448"))
    let defaults = try #require(UserDefaults(suiteName: "pairing-\(UUID())"))
    defaults.set([a], forKey: "servers")
    let store = Credentials()
    store.items[a] = "token-a"
    store.unreadable = [a]

    let model = AppModel(store: store, defaults: defaults, environment: [:])
    await restored(model)
    #expect(model.endpoints.map(\.baseURL.absoluteString) == [a])

    try await model.keep(Endpoint(baseURL: b, token: "token-b"))
    #expect(store.changes == ["write \(b.absoluteString)"])
    #expect(store.items[a] == "token-a")
    #expect(defaults.stringArray(forKey: "servers") == [a, b.absoluteString])

    // a refused write surfaces before the list changes.
    store.failing = [b.absoluteString]
    await #expect(throws: Credentials.Refused.self) { try await model.keep(Endpoint(baseURL: b, token: "other")) }
    await #expect(throws: Credentials.Refused.self) { try await model.remove(b) }
    #expect(model.endpoints.map(\.baseURL.absoluteString) == [a, b.absoluteString])
    #expect(!store.changes.contains { $0.hasSuffix(a) })
}

/// The widget's "Dictate a task" on a phone with no machine leads to
/// setup. The destination waits for the first machine; the request to
/// listen does not, however long setup takes, and nothing asks twice.
@MainActor
@Test
func aDictationTapBeforeSetupOpensTheComposerSilent() async throws {
    let defaults = try #require(UserDefaults(suiteName: "launch-\(UUID())"))
    let model = AppModel(store: Credentials(), defaults: defaults, environment: [:])
    model.arrive(.new(.dictation))
    #expect(model.launch == .new(.typing))

    // the first machine is added; the board comes up and takes the launch.
    try await model.keep(Endpoint(baseURL: #require(URL(string: "http://a.test:7448")), token: ""))
    #expect(model.takeLaunch() == .new(.typing))
    #expect(model.takeLaunch() == nil)

    // with a machine there, a fresh tap asks to listen, once.
    model.arrive(.new(.dictation))
    #expect(model.takeLaunch() == .new(.dictation))
    #expect(model.takeLaunch() == nil)
}

/// The widget's "Live Voice" follows the same rule: before a machine is
/// paired it leads to the page and starts no room; after, it asks once.
@MainActor
@Test
func aLiveVoiceTapBeforeSetupOpensTheComposerSilent() async throws {
    let defaults = try #require(UserDefaults(suiteName: "launch-\(UUID())"))
    let model = AppModel(store: Credentials(), defaults: defaults, environment: [:])
    model.arrive(.new(.live))
    #expect(model.launch == .new(.typing))

    try await model.keep(Endpoint(baseURL: #require(URL(string: "http://a.test:7448")), token: ""))
    #expect(model.takeLaunch() == .new(.typing))

    model.arrive(.new(.live))
    #expect(model.takeLaunch() == .new(.live))
    #expect(model.takeLaunch() == nil)
}

/// A "Dictate a task" tap on a phone whose saved machines are still
/// being read is not a tap before setup: the launch waits as it came, and
/// the restored machines' board gets the request to listen.
@MainActor
@Test
func aDictationTapWhileTheMachinesAreReadStillListens() async throws {
    let a = "http://a.test:7448"
    let defaults = try #require(UserDefaults(suiteName: "launch-\(UUID())"))
    defaults.set([a], forKey: "servers")
    let store = Credentials()
    store.items = [a: "token-a"]
    store.hold()

    let model = AppModel(store: store, defaults: defaults, environment: [:])
    #expect(model.restoring && model.clients.isEmpty)
    model.arrive(.new(.dictation))
    #expect(model.launch == .new(.dictation))

    store.release()
    await restored(model)
    #expect(model.endpoints.map(\.baseURL.absoluteString) == [a])
    #expect(model.takeLaunch() == .new(.dictation))
    #expect(model.takeLaunch() == nil)
}

/// A keychain slow to answer holds up the machines, not the app: the
/// model is built and the main actor runs on while the read is held. It
/// says it is restoring, so the first page is not the one that pairs a
/// first machine, and a link that arrives meanwhile is kept. A machine
/// paired meanwhile is added to the saved ones, not in place of them
/// (#1408).
@MainActor
@Test
func aSlowKeychainDoesNotHoldTheMainActor() async throws {
    let (a, b) = ("http://a.test:7448", "http://b.test:7448")
    let c = try #require(URL(string: "http://c.test:7448"))
    let defaults = try #require(UserDefaults(suiteName: "pairing-\(UUID())"))
    defaults.set([a, b], forKey: "servers")
    let store = Credentials()
    store.items = [a: "token-a", b: "token-b"]
    store.hold()

    // returns with the read still held: built on the main actor, as the
    // app builds it before its first frame.
    let model = AppModel(store: store, defaults: defaults, environment: [:])
    #expect(model.restoring && model.clients.isEmpty)
    for _ in 0 ..< 100 {
        await Task.yield()
    }
    #expect(model.restoring && model.clients.isEmpty)
    let offer = Pairing(url: c, token: "token-c")
    model.pairing = offer
    let paired = Task { try await model.keep(Endpoint(baseURL: c, token: "token-c")) }

    store.release()
    await restored(model)
    try await paired.value
    #expect(model.endpoints.map(\.baseURL.absoluteString) == [a, b, c.absoluteString])
    #expect(model.endpoints.map(\.token) == ["token-a", "token-b", "token-c"])
    #expect(defaults.stringArray(forKey: "servers") == [a, b, c.absoluteString])
    #expect(model.pairing == offer)
}

/// A pairing whose page closed while it waited for the saved machines
/// adds nothing: no credential is written or deleted, and no machine is
/// listed or saved. Dismissing Connect cancels its task; the vault checks
/// that just before it touches the keychain.
@MainActor
@Test
func aPairingCanceledWhileItWaitsAddsNothing() async throws {
    let a = "http://a.test:7448"
    let locked = try #require(URL(string: "http://c.test:7448"))
    let open = try #require(URL(string: "http://d.test:7448"))
    let defaults = try #require(UserDefaults(suiteName: "pairing-\(UUID())"))
    defaults.set([a], forKey: "servers")
    let store = Credentials()
    store.items = [a: "token-a"]
    store.hold()

    let model = AppModel(store: store, defaults: defaults, environment: [:])
    let withToken = Task { try await model.keep(Endpoint(baseURL: locked, token: "token-c")) }
    let withoutToken = Task { try await model.keep(Endpoint(baseURL: open, token: "")) }
    for _ in 0 ..< 100 {
        await Task.yield()
    }
    withToken.cancel()
    withoutToken.cancel()

    store.release()
    await restored(model)
    await #expect(throws: CancellationError.self) { try await withToken.value }
    await #expect(throws: CancellationError.self) { try await withoutToken.value }
    #expect(store.changes.isEmpty)
    #expect(store.items == [a: "token-a"])
    #expect(model.endpoints.map(\.baseURL.absoluteString) == [a])
    #expect(defaults.stringArray(forKey: "servers") == [a])
}

/// With no machine saved there is nothing to wait for: the page that
/// pairs the first one shows at once, and the keychain is not asked.
@MainActor
@Test
func aFirstLaunchRestoresNothing() throws {
    let defaults = try #require(UserDefaults(suiteName: "pairing-\(UUID())"))
    let store = Credentials()
    store.hold()
    let model = AppModel(store: store, defaults: defaults, environment: [:])
    #expect(!model.restoring && model.clients.isEmpty)

    // the single server of an earlier version is a saved machine.
    defaults.set("http://a.test:7448", forKey: "server.url")
    let migrated = AppModel(store: store, defaults: defaults, environment: [:])
    #expect(migrated.restoring)
    #expect(defaults.stringArray(forKey: "servers") == ["http://a.test:7448"])
    store.release()
}

/// The pairing ids of a machine paired, then paired again at the same
/// address with the same token (empty for a tailnet machine).
@MainActor
func repairedPairings(token: String) async throws -> (first: String, second: String) {
    let defaults = try #require(UserDefaults(suiteName: "repair-\(UUID())"))
    let model = AppModel(store: Credentials(), defaults: defaults, environment: [:])
    let url = try #require(URL(string: "http://a.test:7448"))
    try await model.keep(Endpoint(baseURL: url, token: token))
    let first = try #require(model.endpoints.first?.pairing)
    try await model.keep(Endpoint(baseURL: url, token: token))
    let second = try #require(model.endpoints.first?.pairing)
    return (first, second)
}

/// Pairing a machine again at the same address, with the same token or
/// none, is a new pairing; a relaunch keeps the pairing it had. What one
/// pairing kept is not the next's: a first message, a saved photo start
/// (`PendingStartTests`) or a Goal extension (`GoalExtensionTests`).
@MainActor
@Test(arguments: ["", "token-a"])
func pairingAgainAtTheSameAddressIsANewPairing(token: String) async throws {
    let (first, second) = try await repairedPairings(token: token)
    #expect(!first.isEmpty && first != second)

    let defaults = try #require(UserDefaults(suiteName: "relaunch-\(UUID())"))
    let store = Credentials()
    let url = try #require(URL(string: "http://b.test:7448"))
    let model = AppModel(store: store, defaults: defaults, environment: [:])
    try await model.keep(Endpoint(baseURL: url, token: token))
    let paired = try #require(model.endpoints.first?.pairing)
    let relaunched = AppModel(store: store, defaults: defaults, environment: [:])
    for _ in 0 ..< 500 where relaunched.restoring {
        try await Task.sleep(for: .milliseconds(2))
    }
    #expect(relaunched.endpoints.map(\.pairing) == [paired], "the same pairing after a relaunch")

    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "f-\(UUID())"))
    let ref = SessionRef(server: url, id: "s")
    _ = await firsts.start("look", pairing: first, for: ref)
    #expect(await firsts.pending(ref, pairing: second) == nil, "not offered to the new pairing")
    #expect(await firsts.pending(ref, pairing: first) != nil)
}
