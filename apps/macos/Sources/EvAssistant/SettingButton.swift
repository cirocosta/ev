import AppKit
import AssistantKit
import EvKit
import SwiftUI

enum SettingField: String {
    case model = "Model"
    case effort = "Effort"
}

/// An AppKit pop-up keeps a fixed field width and opens with the checked
/// item under the pointer, even with nested provider and effort menus.
struct SettingButton: NSViewRepresentable {
    enum Action: Equatable {
        case pick(ModelChoice, String)
        case custom(String)
    }

    let field: SettingField
    let providers: [ModelProvider]
    let selection: ModelSelection
    let perform: (Action) -> Void

    var value: String {
        switch field {
        case .effort: return effortName(selection.effort)
        case .model:
            let choice = selection.choice
            return choice.provider.isEmpty || choice.model.isEmpty ? "Unknown" : choice.model
        }
    }

    private var active: ModelProvider? {
        providers.first { $0.id == selection.choice.provider }
    }

    private var availableEfforts: [String] {
        let model = selection.choice.model
        return model.isEmpty ? [] : active?.catalog.efforts(for: model) ?? []
    }

    func makeNSView(context _: Context) -> NSPopUpButton {
        let button = NSPopUpButton(frame: .zero, pullsDown: false)
        button.setAccessibilityLabel(field.rawValue)
        button.setContentHuggingPriority(.defaultLow, for: .horizontal)
        button.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        button.cell?.lineBreakMode = .byTruncatingMiddle
        return button
    }

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func updateNSView(_ button: NSPopUpButton, context: Context) {
        button.isEnabled = context.environment.isEnabled && (field == .model || !availableEfforts.isEmpty)
        context.coordinator.update(button, from: self)
    }

    static func dismantleNSView(_ button: NSPopUpButton, coordinator _: Coordinator) {
        // AppKit can retain a tracking menu after SwiftUI removes the picker.
        button.isEnabled = false
    }

    @MainActor final class Coordinator: NSObject {
        private var previous: SettingButton?
        private weak var button: NSPopUpButton?
        private weak var current: NSMenuItem?

        func update(_ button: NSPopUpButton, from picker: SettingButton) {
            // Keep the menu in place through unrelated feed updates.
            let old = previous
            previous = picker
            guard old?.selection != picker.selection || old?.providers != picker.providers ||
                old?.field != picker.field else { return }
            self.button = button
            let menu = NSMenu()
            menu.autoenablesItems = false
            switch picker.field {
            case .model: picker.models(in: menu, target: self)
            case .effort: picker.efforts(in: menu, target: self)
            }
            current = menu.items.first { $0.state == .on }
            button.menu = menu
            button.select(current)
            button.toolTip = [picker.active?.title ?? picker.selection.choice.provider, current?.title]
                .compactMap(\.self).joined(separator: " · ")
        }

        @objc func choose(_ item: NSMenuItem) {
            // AppKit selects eagerly. Only the journal can move the checkmark.
            button?.select(current)
            var menu = item.menu
            while let parent = menu?.supermenu {
                menu = parent
            }
            guard let button, button.isEnabled, item.isEnabled, let menu, menu === button.menu,
                  let action = item.representedObject as? Action else { return }
            previous?.perform(action)
        }
    }

    private func models(in menu: NSMenu, target: Coordinator) {
        let choice = selection.choice
        if choice.provider.isEmpty {
            menu.heading(choice.model.isEmpty ? "Unknown provider" : "Unknown provider · \(choice.model)")
        } else {
            menu.heading(active?.title ?? choice.provider)
        }
        if active?.catalog.models.contains(choice.model) != true {
            menu.addCurrent(value)
        }
        if let active {
            addModels(active, to: menu, target: target)
        }
        let others = providers.filter { $0.id != choice.provider }
        if !others.isEmpty {
            menu.addItem(.separator())
        }
        for provider in others {
            addModels(provider, to: menu.group(provider.title), target: target)
        }
    }

    private func addModels(_ provider: ModelProvider, to menu: NSMenu, target: Coordinator) {
        for model in provider.catalog.models {
            let choice = ModelChoice(provider: provider.id, model: model)
            if choice == selection.choice {
                menu.addCurrent(model)
            } else if provider.catalog.keeps(selection.effort, movingTo: model) {
                menu.add(model, .pick(choice, selection.effort), target)
            } else {
                let group = menu.group(model)
                group.heading("Choose Effort")
                for effort in provider.catalog.efforts(for: model) {
                    group.add(effortName(effort), .pick(choice, effort), target)
                }
            }
        }
        if provider.isClaude {
            menu.add("Other Model…", .custom(provider.id), target)
        }
    }

    private func efforts(in menu: NSMenu, target: Coordinator) {
        let values = availableEfforts
        if !values.contains(selection.effort) {
            menu.addCurrent(value)
        }
        for effort in values {
            if effort == selection.effort {
                menu.addCurrent(effortName(effort))
            } else {
                menu.add(effortName(effort), .pick(selection.choice, effort), target)
            }
        }
    }
}

private extension NSMenu {
    func heading(_ title: String) {
        let item = NSMenuItem.sectionHeader(title: title)
        item.isEnabled = false
        addItem(item)
    }

    func addCurrent(_ title: String) {
        addItem(withTitle: title, action: nil, keyEquivalent: "").state = .on
    }

    func group(_ title: String) -> NSMenu {
        let submenu = NSMenu(title: title)
        submenu.autoenablesItems = false
        addItem(withTitle: title, action: nil, keyEquivalent: "").submenu = submenu
        return submenu
    }

    func add(_ title: String, _ action: SettingButton.Action, _ target: SettingButton.Coordinator) {
        let item = addItem(withTitle: title, action: #selector(SettingButton.Coordinator.choose), keyEquivalent: "")
        item.target = target
        item.representedObject = action
    }
}
