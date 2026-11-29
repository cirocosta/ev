#if DEBUG
    import Foundation
    import os

    /// A saved machine whose credential the keychain fails to read once,
    /// as a device not unlocked since it started (#1904):
    /// `EV_CREDENTIAL_FIXTURE=1` starts the app with it, in defaults of
    /// its own, so the retry page and its recovery can be seen without a
    /// server or a locked phone. The machine's address answers nothing.
    enum CredentialFixture {
        static let address = "http://127.0.0.1:9"

        static var isOn: Bool {
            ProcessInfo.processInfo.environment["EV_CREDENTIAL_FIXTURE"] != nil
        }

        @MainActor
        static func model() -> AppModel {
            let suite = "credential-fixture"
            UserDefaults().removePersistentDomain(forName: suite)
            let defaults = UserDefaults(suiteName: suite) ?? .standard
            defaults.set([address], forKey: "servers")
            return AppModel(store: LockedOnce(), defaults: defaults, environment: [:]) { _, _ in }
        }

        /// Fails every read for three seconds from the first, as a device
        /// unlocked a moment after the app opened, then gives a token: the
        /// read at launch and the one when the app comes to the front
        /// both fail, and a later Try Again reads it.
        final class LockedOnce: CredentialStore {
            private let first = OSAllocatedUnfairLock<Date?>(initialState: nil)

            struct Locked: Error {}

            func read(account _: String) throws -> String? {
                let since = first.withLock { first in
                    if first == nil {
                        first = Date()
                    }
                    return first ?? Date()
                }
                guard Date().timeIntervalSince(since) > 3 else { throw Locked() }
                return "fixture-token"
            }

            func write(_: String, account _: String) throws {}
            func delete(account _: String) throws {}
        }
    }
#endif
