import Foundation

/// A model by the provider that serves it. Two providers can offer a
/// model of the same name, with different efforts: the name alone does
/// not say which one was picked.
public struct ModelChoice: Hashable, Sendable {
    public var provider: String
    public var model: String

    public init(provider: String, model: String) {
        self.provider = provider
        self.model = model
    }
}

/// What a new session is asked to run on: a model of a provider, an
/// effort, and whether a person picked the model or it is the machine's
/// usual one.
public struct ModelSelection: Equatable, Sendable {
    public var choice: ModelChoice
    public var effort: String
    /// Picked by hand. Such a pick is never moved to another provider or
    /// model without saying so.
    public var deliberate: Bool

    public init(choice: ModelChoice, effort: String, deliberate: Bool = false) {
        self.choice = choice
        self.effort = effort
        self.deliberate = deliberate
    }
}

public extension Catalog.Provider {
    /// Whether a session stored with `effort` can move to `model` and
    /// keep it. Unlike `accepts`, no effort is not one to keep: the server
    /// journals a move as it is sent and fills nothing in, so a session
    /// with none would reach a model that names its efforts without one,
    /// and its next turn would fail. Such a move names an effort too.
    func keeps(_ effort: String, movingTo model: String) -> Bool {
        let offered = efforts(for: model)
        return offered.isEmpty || offered.contains(effort)
    }
}

public extension Catalog {
    /// Whether this server offers `choice`. A server that lists no
    /// providers has one, its usual: only the model's name can be checked,
    /// and a server that lists no models is taken at its word.
    func offers(_ choice: ModelChoice) -> Bool {
        if providers.isEmpty {
            return models.isEmpty || models.contains(choice.model)
        }
        return providers.contains { $0.name == choice.provider && $0.models.contains(choice.model) }
    }

    /// The efforts `choice` can run at: those of its own provider, never
    /// of another that offers a model of the same name.
    func efforts(for choice: ModelChoice) -> [String] {
        if let provider = providers.first(where: { $0.name == choice.provider }) {
            return provider.efforts(for: choice.model)
        }
        return providers.isEmpty ? efforts : []
    }

    /// Whether `choice` can run at `effort`. A model that names no efforts
    /// takes any; an empty effort leaves it to the server.
    func accepts(_ effort: String, for choice: ModelChoice) -> Bool {
        let offered = efforts(for: choice)
        return effort.isEmpty || offered.isEmpty || offered.contains(effort)
    }

    /// The effort to run `choice` at: `effort` when it takes it, else
    /// medium when it offers that, else the first it offers.
    func effort(keeping effort: String, for choice: ModelChoice) -> String {
        if accepts(effort, for: choice) {
            return effort
        }
        let offered = efforts(for: choice)
        return offered.contains("medium") ? "medium" : offered.first ?? ""
    }

    /// What `selection` becomes on this server, whose usual choice and
    /// effort are `usual`. A choice the server offers stays exactly as it
    /// is, with an effort it can run at. One nobody picked follows the
    /// server's usual, effort and all. A deliberate pick the server does not offer falls
    /// back to the usual too, and is then no longer deliberate: the caller
    /// sees that and says so.
    func settled(_ selection: ModelSelection, usual: ModelSelection) -> ModelSelection {
        var next = selection
        if !selection.deliberate || selection.choice.model.isEmpty || !offers(selection.choice) {
            // the machine's usual choice comes with its usual effort, not
            // the effort another machine's choice had.
            next = usual
            next.deliberate = false
        }
        if next.effort.isEmpty {
            next.effort = usual.effort
        }
        next.effort = effort(keeping: next.effort, for: next.choice)
        return next
    }
}
