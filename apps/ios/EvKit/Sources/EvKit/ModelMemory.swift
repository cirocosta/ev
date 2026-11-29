import Foundation

/// The model, provider and effort the last session started with on each
/// machine, so a new session starts on it again rather than on the
/// server's default.
public struct ModelMemory {
    private let defaults: UserDefaults
    private static let key = "startModels"

    public init(_ defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The last start on `machine`. An empty provider is the server's
    /// usual one, named by `usual`.
    public func recall(on machine: URL, usual: String) -> ModelSelection? {
        guard let kept = stored[Self.name(machine)], kept.count == 3, !kept[1].isEmpty else { return nil }
        let provider = kept[0].isEmpty ? usual : kept[0]
        return ModelSelection(choice: ModelChoice(provider: provider, model: kept[1]), effort: kept[2])
    }

    /// Keeps what a session on `machine` started with; an empty provider
    /// is the server's usual one.
    public func remember(provider: String, model: String, effort: String, on machine: URL) {
        guard !model.isEmpty else { return }
        var all = stored
        all[Self.name(machine)] = [provider, model, effort]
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
