import EvKit
import SwiftUI

/// What a session is, in its one menu under what can be done with it:
/// what it runs on, which can be changed here to another provider's model
/// or another effort; then where it works, with what permissions, and who
/// controls it.
struct SessionDetails: View {
    let model: SessionModel

    var body: some View {
        if let info = model.info {
            Section {
                Menu {
                    // every provider's models: a session whose provider
                    // stopped serving is moved to one that does.
                    ForEach(model.catalog?.providers ?? []) { provider in
                        Section(provider.name) {
                            ForEach(provider.models, id: \.self) { name in
                                let current = provider.name == info.provider && name == info.model
                                // the session's own model stays one row;
                                // its effort is the menu beneath.
                                if current || provider.keeps(info.effort, movingTo: name) {
                                    Button {
                                        Task { await model.change(provider: provider.name, model: name) }
                                    } label: {
                                        if current {
                                            Label(name, systemImage: "checkmark")
                                        } else {
                                            Text(name)
                                        }
                                    }
                                    .disabled(current)
                                } else {
                                    // the session's effort is not one this
                                    // model runs at, or it has none: the
                                    // effort is chosen with the model, in
                                    // one change.
                                    Menu(name) {
                                        ForEach(provider.efforts(for: name), id: \.self) { effort in
                                            Button(effort.capitalized) {
                                                Task {
                                                    await model.change(
                                                        provider: provider.name, model: name, effort: effort
                                                    )
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } label: {
                    Label(
                        [info.provider, info.model].filter { !$0.isEmpty }.joined(separator: " · "),
                        systemImage: "cpu"
                    )
                }
                let efforts = model.catalog?.providers.first { $0.name == info.provider }?
                    .efforts(for: info.model) ?? []
                if !efforts.isEmpty {
                    Menu {
                        ForEach(efforts, id: \.self) { effort in
                            Button {
                                Task { await model.change(effort: effort) }
                            } label: {
                                if effort == info.effort {
                                    Label(effort.capitalized, systemImage: "checkmark")
                                } else {
                                    Text(effort.capitalized)
                                }
                            }
                        }
                    } label: {
                        // a session stored with none says so, not " effort".
                        Label(
                            info.effort.isEmpty ? "Choose effort" : "\(info.effort.capitalized) effort",
                            systemImage: "gauge.with.dots.needle.50percent"
                        )
                    }
                }
            }
            Section {
                if info.assistant == nil {
                    Label(Self.path(info.cwd), systemImage: "folder")
                    Label(
                        info.permissions.isEmpty ? "Permissions unknown" : info.permissions.sentenceCased,
                        systemImage: "lock.shield"
                    )
                }
                if !info.controller.isEmpty {
                    Label("Controlled by \(info.controller)", systemImage: "hand.point.up.left")
                }
            }
        }
        Button("Copy Session ID", systemImage: "doc.on.doc") {
            UIPasteboard.general.string = model.id
        }
    }

    /// A path a menu can wrap at its separators. A menu typesets its
    /// titles as words of a language, and a long path, one word to it,
    /// was hyphenated: `/home/cirocosta/.lo-cal/state`. A break after
    /// each `/` gives the line somewhere to end instead.
    nonisolated static func path(_ path: String) -> String {
        path.replacingOccurrences(of: "/", with: "/\u{200B}")
    }
}
