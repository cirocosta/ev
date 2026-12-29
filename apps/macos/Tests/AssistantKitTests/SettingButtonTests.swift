import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import Testing

@MainActor private final class SettingsMenu {
    let button = NSPopUpButton(frame: .zero, pullsDown: false)
    let target = SettingButton.Coordinator()
    var actions: [SettingButton.Action] = []
    var selection = ModelSelection(choice: ModelChoice(provider: "work", model: "same"), effort: "max")
    var providers: [ModelProvider]

    init() throws {
        let json = """
        [{"name":"work","models":["same","next"],"efforts":["low","max"]},
         {"name":"second","models":["same","fast"],"efforts":["low","max"],"model_efforts":{"same":["low"]}}]
        """
        let catalog = try JSONDecoder().decode([EvKit.Catalog.Provider].self, from: Data(json.utf8))
        providers = catalog
            .map { ModelProvider(catalog: $0, title: $0.name.capitalized, isClaude: $0.name == "second") }
    }

    func update(_ field: SettingField = .model) throws -> NSMenu {
        let picker = SettingButton(field: field, providers: providers, selection: selection) { [weak self] in
            self?.actions.append($0)
        }
        target.update(button, from: picker)
        return try #require(button.menu)
    }

    func choose(_ item: NSMenuItem) throws {
        let action = try #require(item.action)
        #expect(NSApplication.shared.sendAction(action, to: item.target, from: item))
    }
}

@Test @MainActor func `the provider heading cannot replace the checked model`() throws {
    let ui = try SettingsMenu()
    let menu = try ui.update()
    let header = try #require(menu.items.first)
    #expect(header.title == "Work")
    #expect(!header.isEnabled)
    #expect(ui.button.titleOfSelectedItem == "same")
    #expect(menu.items.filter { $0.state == .on }.map(\.title) == ["same"])
    let next = try #require(menu.item(withTitle: "next"))
    try ui.choose(next)
    #expect(ui.actions == [.pick(ModelChoice(provider: "work", model: "next"), "max")])
    #expect(ui.button.titleOfSelectedItem == "same")
    #expect(try ui.update() === menu)
    ui.selection.choice.model = "next"
    _ = try ui.update()
    #expect(ui.button.titleOfSelectedItem == "next")
    try ui.choose(next)
    #expect(ui.actions.count == 1)
}

@Test @MainActor func `a provider switch asks for an effort only when necessary`() throws {
    let ui = try SettingsMenu()
    let menu = try ui.update()
    #expect(menu.item(withTitle: "Other Model…") == nil)
    let other = try #require(menu.item(withTitle: "Second")?.submenu)
    let incompatible = try #require(other.item(withTitle: "same")?.submenu)
    #expect(incompatible.items.map(\.title) == ["Choose Effort", "Low"])
    try ui.choose(#require(incompatible.item(withTitle: "Low")))
    try ui.choose(#require(other.item(withTitle: "fast")))
    try ui.choose(#require(other.item(withTitle: "Other Model…")))
    #expect(ui.actions == [
        .pick(ModelChoice(provider: "second", model: "same"), "low"),
        .pick(ModelChoice(provider: "second", model: "fast"), "max"),
        .custom("second"),
    ])
    #expect(ui.button.titleOfSelectedItem == "same")
}

@Test @MainActor func `an unlisted model and effort keep their checkmarks until changed`() throws {
    let ui = try SettingsMenu()
    ui.selection = ModelSelection(choice: ModelChoice(provider: "second", model: "custom"), effort: "xhigh")
    let menu = try ui.update()
    #expect(menu.item(withTitle: "custom")?.state == .on)
    let effort = try SettingsMenu()
    effort.selection = ui.selection
    let choices = try effort.update(.effort)
    #expect(choices.item(withTitle: "Extra High")?.state == .on)
    try effort.choose(#require(choices.item(withTitle: "Max")))
    #expect(effort.actions == [.pick(ui.selection.choice, "max")])
}

@Test @MainActor func `a partial journal has no implied connection, model or effort`() throws {
    let ui = try SettingsMenu()
    ui.selection = ModelSelection(choice: ModelChoice(provider: "", model: "same"), effort: "")
    let menu = try ui.update()
    #expect(ui.button.titleOfSelectedItem == "Unknown")
    #expect(menu.item(withTitle: "Work")?.submenu != nil)
    #expect(menu.item(withTitle: "Second")?.submenu != nil)
    ui.selection.choice = ModelChoice(provider: "work", model: "")
    _ = try ui.update()
    #expect(ui.button.titleOfSelectedItem == "Unknown")
    let effort = try SettingsMenu()
    effort.selection = ui.selection
    _ = try effort.update(.effort)
    #expect(effort.button.titleOfSelectedItem == "Unknown")
    #expect(ui.actions.isEmpty && effort.actions.isEmpty)
}

@Test @MainActor func `retired and disabled menu items cannot deliver a choice`() throws {
    let ui = try SettingsMenu()
    let menu = try ui.update()
    let retired = try #require(menu.item(withTitle: "next"))
    ui.button.isEnabled = false
    try ui.choose(retired)
    ui.button.isEnabled = true
    var catalog = ui.providers[0].catalog
    catalog.models = ["same", "new"]
    ui.providers[0] = ModelProvider(catalog: catalog, title: "Work", isClaude: false)
    let changed = try ui.update()
    #expect(changed !== menu)
    #expect(changed.item(withTitle: "next") == nil)
    try ui.choose(retired)
    #expect(ui.actions.isEmpty)
    let replacement = try #require(changed.item(withTitle: "new"))
    ui.providers = []
    let offline = try ui.update()
    #expect(offline.item(withTitle: "new") == nil)
    #expect(ui.button.titleOfSelectedItem == "same")
    try ui.choose(replacement)
    #expect(ui.actions.isEmpty)
}

@Test @MainActor func `an action from a dismissed picker cannot change the model`() throws {
    let ui = try SettingsMenu()
    let next = try #require(ui.update().item(withTitle: "next"))
    SettingButton.dismantleNSView(ui.button, coordinator: ui.target)
    try ui.choose(next)
    #expect(ui.actions.isEmpty)
}
