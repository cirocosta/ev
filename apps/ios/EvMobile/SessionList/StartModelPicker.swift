import EvKit
import SwiftUI

/// The model, effort, and permissions chosen for a new session.
struct StartModelPicker: View {
    let catalog: Catalog?
    let catalogAnswered: Bool
    let usualName: String
    @Binding var selection: ModelSelection
    @Binding var permissions: String
    let retry: () -> Void

    var body: some View {
        let name = catalog == nil ? "" : selection.choice.model
        let restriction = permissions == "ask" ? "Ask" : permissions == "read-only" ? "Read only" : nil
        let label = catalog == nil && catalogAnswered ? "Models unavailable" : name.isEmpty ? "Model" : name
        let title = [label, restriction].compactMap(\.self).joined(separator: " · ")
        let effort = catalog == nil ? "" : selection.effort
        return Menu { settings } label: {
            Chip(title, symbol: "cpu")
        }
        .accessibilityIdentifier("model-picker")
        .accessibilityValue(effort.isEmpty ? "" : "\(effort.capitalized) effort")
    }

    @ViewBuilder
    var settings: some View {
        if let catalog {
            Picker("Model", selection: pick) {
                ForEach(usual?.models ?? catalog.models, id: \.self) {
                    Text($0).tag(ModelChoice(provider: usualName, model: $0))
                }
            }
            // the other providers the server knows, each a menu of its models.
            ForEach(others) { other in
                Picker(other.name, selection: pick) {
                    ForEach(other.models, id: \.self) { Text($0).tag(ModelChoice(provider: other.name, model: $0)) }
                }
                .pickerStyle(.menu)
            }
            Picker("Effort", selection: $selection.effort) {
                ForEach(efforts, id: \.self) { Text($0.capitalized).tag($0) }
            }
            .pickerStyle(.menu)
        } else if catalogAnswered {
            Button("Retry Loading Models", systemImage: "arrow.clockwise") {
                retry()
            }
        }
        Picker("Permissions", selection: $permissions) {
            Text("Full access").tag("full-access")
            Text("Ask before acting").tag("ask")
            Text("Read only").tag("read-only")
        }
        .pickerStyle(.menu)
    }

    /// A pick by hand: that provider's model, at an effort it runs at.
    var pick: Binding<ModelChoice> {
        Binding {
            selection.choice
        } set: { choice in
            guard let catalog, catalog.offers(choice) else { return }
            selection.choice = choice
            selection.deliberate = true
            selection.effort = catalog.effort(keeping: selection.effort, for: choice)
        }
    }

    var usual: Catalog.Provider? {
        catalog?.providers.first { $0.name == usualName }
    }

    var others: [Catalog.Provider] {
        (catalog?.providers ?? []).filter { $0.name != usual?.name && !$0.models.isEmpty }
    }

    /// The efforts the chosen model can run at, on its own provider.
    var efforts: [String] {
        let offered = catalog?.efforts(for: selection.choice) ?? []
        return offered.isEmpty ? [selection.effort] : offered
    }
}
