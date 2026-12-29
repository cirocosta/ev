import AssistantKit
import EvKit
import SwiftUI

struct ModelPicker: View {
    let book: Notebook
    let page: Page
    let settings: ModelSelection
    @State private var providers: [ModelProvider] = []
    @State private var failure: String?
    @State private var attempt = 0
    @State private var custom: ModelProvider?

    private var canEdit: Bool {
        let controller = page.view?.controller ?? ""
        return book.writable && book.page === page &&
            (controller.isEmpty || controller == book.daemon.client)
    }

    private var hint: String? {
        if book.newer != nil {
            return "Show the latest chapter to change settings."
        }
        if page.view?.closed == true {
            return "Continue in a new chapter to change settings."
        }
        if !book.writable {
            return "Waiting for the assistant to reconnect."
        }
        if page.view?.turn != nil, canEdit {
            return "Changes apply to the next turn."
        }
        return nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            if let custom {
                CustomModel(
                    provider: custom, settings: settings, canEdit: canEdit && !page.changingModel,
                    cancel: {
                        page.dismissModelError()
                        self.custom = nil
                    }, use: select,
                )
            } else {
                picker(.model)
                picker(.effort)
            }
            if let failure {
                HStack {
                    Text(failure).font(.callout)
                    Spacer()
                    Button("Retry") { attempt += 1 }
                }
            }
            switch page.modelError {
            case .unconfirmed:
                Text("Couldn’t confirm the change. Showing the last known model and effort.").font(.callout)
            case let .notice(error):
                Text(error).font(.callout).textSelection(.enabled)
            case nil:
                if failure == nil, let hint {
                    Text(hint).font(.callout).foregroundStyle(.secondary)
                }
            }
        }
        .task(id: attempt) { await load() }
        .onDisappear { page.dismissModelError() }
    }

    @ViewBuilder private func picker(_ field: SettingField) -> some View {
        let button = SettingButton(field: field, providers: providers, selection: settings) { action in
            switch action {
            case let .pick(choice, effort): select(choice, effort)
            case let .custom(id): custom = providers.first { $0.id == id }
            }
        }
        HStack {
            Text(field.rawValue)
            Spacer()
            // Show the journal value immediately. Installing two AppKit
            // menus before the catalog arrives delays the first frame.
            Group {
                if providers.isEmpty {
                    Text(button.value).lineLimit(1).truncationMode(.middle)
                        .foregroundStyle(.secondary)
                        .padding(.leading, 12).padding(.trailing, 28)
                        .frame(maxWidth: .infinity, alignment: .leading)
                } else {
                    button.disabled(!canEdit || page.changingModel)
                }
            }
            .frame(width: 204, height: 24)
        }
    }

    private func select(_ choice: ModelChoice, _ effort: String) {
        let next = ModelSelection(choice: choice, effort: effort)
        Task { await page.changeModel(from: settings, to: next, in: book) }
    }

    private func load() async {
        providers = []
        custom = nil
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
    case "": "Unknown"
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
            .accessibilityLabel("\(provider.title) model ID")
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
