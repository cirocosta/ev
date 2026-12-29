import AssistantKit
import EvKit
import SwiftUI

struct ModelPicker: View {
    let book: Notebook
    let page: Page
    let settings: ModelSelection
    @State private var providers: [ModelProvider] = []
    @State private var failure: String?
    @State private var custom: ModelProvider?

    private var active: ModelProvider? {
        providers.first { $0.id == settings.choice.provider }
    }

    private var canEdit: Bool {
        let controller = page.view?.controller ?? ""
        return book.writable && book.page === page &&
            (controller.isEmpty || controller == book.daemon.client)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            if let custom {
                CustomModel(
                    provider: custom, settings: settings, canEdit: canEdit && !page.changingModel,
                    cancel: { self.custom = nil }, use: select,
                )
            } else {
                picker(.model)
                picker(.effort)
                    .disabled(active?.catalog.efforts(for: settings.choice.model).isEmpty != false)
            }
            if let failure {
                HStack {
                    Text(failure).font(.callout)
                    Spacer()
                    Button("Retry") { Task { await load() } }
                }
            } else if let error = page.modelError {
                Text(error).font(.callout).textSelection(.enabled)
            } else if page.view?.turn != nil, canEdit {
                Text("Changes apply to the next turn.").font(.callout).foregroundStyle(.secondary)
            }
        }
        .task { await load() }
    }

    private func picker(_ field: SettingField) -> some View {
        HStack {
            Text(field.rawValue)
            Spacer()
            SettingButton(field: field, providers: providers, selection: settings) { action in
                switch action {
                case let .pick(choice, effort): select(choice, effort)
                case let .custom(id): custom = providers.first { $0.id == id }
                }
            }
            .frame(width: 204)
            .disabled(!canEdit || page.changingModel || providers.isEmpty)
        }
    }

    private func select(_ choice: ModelChoice, _ effort: String) {
        let next = ModelSelection(choice: choice, effort: effort)
        Task { await page.changeModel(from: settings, to: next, in: book) }
    }

    private func load() async {
        failure = nil
        do {
            providers = try await book.daemon.modelProviders(on: page.target.domain)
        } catch {
            if !Task.isCancelled {
                failure = error.localizedDescription
            }
        }
    }
}

func effortName(_ effort: String) -> String {
    switch effort {
    case "": "Default"
    case "xhigh": "Extra High"
    default: effort.capitalized
    }
}

private struct CustomModel: View {
    let provider: ModelProvider
    let settings: ModelSelection
    let canEdit: Bool
    let cancel: () -> Void
    let use: (ModelChoice, String) -> Void
    @State private var name = ""
    @State private var effort = ""
    @State private var submitted: ModelChoice?
    @FocusState private var focused: Bool

    private var model: String {
        name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var needsEffort: Bool {
        !provider.catalog.keeps(settings.effort, movingTo: model)
    }

    private var ready: Bool {
        canEdit && !model.isEmpty && (!needsEffort || provider.catalog.efforts(for: model).contains(effort))
    }

    var body: some View {
        Text("\(provider.title) model ID").font(.headline)
        TextField("claude-fable-5-2", text: $name)
            .accessibilityLabel("Claude model ID")
            .focused($focused)
            .onAppear { focused = true }
            .onSubmit(submit)
            .disabled(!canEdit)
            .onChange(of: settings) {
                if settings.choice == submitted {
                    cancel()
                }
            }
        if needsEffort {
            Picker("Effort", selection: $effort) {
                Text("Choose Effort…").tag("")
                ForEach(provider.catalog.efforts(for: model), id: \.self) { Text(effortName($0)).tag($0) }
            }
            .disabled(!canEdit)
        }
        HStack {
            Spacer()
            Button("Cancel", action: cancel).keyboardShortcut(.cancelAction)
            Button("Use Model", action: submit).disabled(!ready)
        }
    }

    private func submit() {
        guard ready else { return }
        let choice = ModelChoice(provider: provider.id, model: model)
        if choice == settings.choice, !needsEffort {
            cancel()
        } else {
            submitted = choice
            use(choice, needsEffort ? effort : settings.effort)
        }
    }
}
