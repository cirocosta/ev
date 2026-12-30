import EvKit

/// What the session runs on: a model by its provider, and its effort.
extension NewSessionView {
    /// The provider the server uses when none is named.
    var usualName: String {
        target?.info?.defaults.provider ?? ""
    }

    var catalogKey: StartCatalogKey? {
        target.flatMap { StartCatalogKey($0, retry: catalogRetry) }
    }

    var currentCatalog: (key: StartCatalogKey, models: Catalog?)? {
        guard let catalogRead, catalogRead.key == catalogKey else { return nil }
        return catalogRead
    }

    var catalog: Catalog? {
        currentCatalog?.models
    }

    func loadCatalog() async {
        guard !Task.isCancelled else { return }
        catalogRead = nil
        guard let target, let key = StartCatalogKey(target, retry: catalogRetry) else { return }
        let loaded = try? await target.client.catalog()
        // only the answer of the machine the session would start on now:
        // one held since before the target changed is another machine's.
        guard !Task.isCancelled, key == catalogKey else { return }
        catalogRead = (key, loaded)
        guard let loaded else { return }
        let defaults = target.info?.defaults
        let usual = loaded.usual(
            ModelSelection(
                choice: ModelChoice(provider: usualName, model: defaults?.model ?? loaded.models.first ?? ""),
                effort: defaults?.effort ?? "medium"
            ),
            remembered: ModelMemory().recall(on: target.id)
        )
        let before = selection
        selection = loaded.settled(before, usual: usual)
        if before.deliberate, !selection.deliberate {
            // a pick by hand is not moved without a word.
            error = "\(name(of: target.id)) does not offer \(before.choice.model) on \(before.choice.provider). "
                + "The model is now \(selection.choice.model)."
        }
    }

    /// Checks a new start against the target it will actually use.
    func checked(on target: Machine) throws -> StartSettings {
        guard let catalog else {
            let message = currentCatalog == nil ? "Still reading the server’s models. Try again in a moment."
                : "Could not load the server’s models. Open the model picker to retry."
            throw StartRefusal(message)
        }
        if selection.deliberate, !catalog.offers(selection.choice) || !catalog.accepts(
            selection.effort,
            for: selection.choice
        ) {
            throw StartRefusal("\(name(of: target.id)) does not offer this model and effort. Choose another.")
        }
        return StartSettings(selection, usual: usualName)
    }
}
