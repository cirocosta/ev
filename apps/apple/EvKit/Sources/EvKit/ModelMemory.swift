import Foundation

/// The provider, model and effort the last session started with on each
/// machine, as the server recorded them, so a new session starts on them
/// again rather than on the server's default.
public struct ModelMemory {
    private let defaults: UserDefaults
    private static let key = "startModels"

    public init(_ defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The last start on `machine`.
    public func recall(on machine: URL) -> ModelSelection? {
        guard let kept = stored[Self.name(machine)], kept.count == 3, !kept[0].isEmpty, !kept[1].isEmpty else {
            return nil
        }
        return ModelSelection(choice: ModelChoice(provider: kept[0], model: kept[1]), effort: kept[2])
    }

    /// Keeps what the server says a session on `machine` started with.
    /// The provider is the one it names, never left to a default that
    /// may change: two providers can offer a model of the same name.
    public func remember(_ session: SessionInfo, on machine: URL) {
        guard !session.provider.isEmpty, !session.model.isEmpty else { return }
        var all = stored
        all[Self.name(machine)] = [session.provider, session.model, session.effort]
        defaults.set(all, forKey: Self.key)
    }

    private var stored: [String: [String]] {
        defaults.dictionary(forKey: Self.key) as? [String: [String]] ?? [:]
    }

    /// A machine by its server's address, without a pairing's fragment.
    private static func name(_ machine: URL) -> String {
        var parts = URLComponents(url: machine, resolvingAgainstBaseURL: false)
        parts?.fragment = nil
        return parts?.string ?? machine.absoluteString
    }
}

public extension Catalog {
    /// The machine's usual choice: what it last started with, while this
    /// server still offers it, else `usual`, the server's default.
    func usual(_ usual: ModelSelection, remembered: ModelSelection?) -> ModelSelection {
        guard let remembered, offers(remembered.choice) else { return usual }
        return ModelSelection(
            choice: remembered.choice,
            effort: effort(keeping: remembered.effort, for: remembered.choice)
        )
    }
}
