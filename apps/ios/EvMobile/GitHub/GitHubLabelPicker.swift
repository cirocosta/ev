import EvKit
import SwiftUI

/// One visit owns its selections until the caller accepts them.
struct GitHubLabelPicker: View {
    private let initial: Set<String>
    let confirmTitle: LocalizedStringKey
    let onlySelected: Bool
    let load: (Int) async throws -> GitHub.LabelPage
    let confirm: (Set<String>) async throws -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var selection: Set<String>
    @State private var labels: [GitHub.Label]?
    @State private var query = ""
    @State private var nextPage: Int? = 1
    @State private var retry = 0
    @State private var loadFailure: ErrorText?
    @State private var failure: ErrorText?
    @State private var applying = false

    init(
        selected: Set<String>, confirmTitle: LocalizedStringKey, onlySelected: Bool = false,
        load: @escaping (Int) async throws -> GitHub.LabelPage, confirm: @escaping (Set<String>) async throws -> Void
    ) {
        initial = selected
        self.confirmTitle = confirmTitle
        self.onlySelected = onlySelected
        self.load = load
        self.confirm = confirm
        _selection = State(initialValue: selected)
    }

    var body: some View {
        NavigationStack {
            List {
                if let failure {
                    Label(failure.summary, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(Theme.failed)
                        .errorDetail(failure)
                }
                if let labels {
                    let filtered = labels.filter { label in
                        query.isEmpty || label.name.localizedStandardContains(query)
                    }
                    if filtered.isEmpty, nextPage == nil {
                        if query.isEmpty {
                            ContentUnavailableView("No Labels", systemImage: "tag")
                        } else {
                            ContentUnavailableView.search(text: query)
                        }
                    }
                    ForEach(filtered) { label in
                        row(label)
                    }
                }
                if let loadFailure {
                    Text(loadFailure.summary).font(.footnote).errorDetail(loadFailure)
                    Button("Try Again") { retry += 1 }
                } else if nextPage != nil {
                    ProgressView()
                        .frame(maxWidth: .infinity, alignment: .center)
                        .accessibilityLabel("Loading labels")
                }
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .background { Theme.background.ignoresSafeArea() }
            .navigationTitle("Labels")
            .navigationBarTitleDisplayMode(.inline)
            .searchable(text: $query, prompt: "Find Labels")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(applying)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(confirmTitle) { Task { await apply() } }
                        .disabled(labels == nil || applying)
                        .accessibilityIdentifier("confirm-github-labels")
                }
            }
        }
        .interactiveDismissDisabled(applying)
        .task(id: retry) { await reload() }
    }

    private func row(_ label: GitHub.Label) -> some View {
        let selected = selection.contains(label.name)
        return Button {
            if !selection.insert(label.name).inserted {
                selection.remove(label.name)
            }
        } label: {
            HStack(spacing: Space.close) {
                Circle()
                    .fill(color(label.color))
                    .frame(width: 9, height: 9)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: Space.hair) {
                    Text(label.name)
                        .foregroundStyle(Theme.ink)
                    if let detail = label.description, !detail.isEmpty {
                        Text(detail)
                            .font(.footnote)
                            .foregroundStyle(Theme.inkDim)
                    }
                }
                Spacer(minLength: Space.close)
                if selected {
                    Image(systemName: "checkmark")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(Color.accentColor)
                        .accessibilityHidden(true)
                }
            }
            .frame(minHeight: 44)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .listRowBackground(Color.clear)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("github-label-\(label.name)")
        .disabled(applying)
    }

    private func reload() async {
        loadFailure = nil
        if onlySelected {
            labels = initial.sorted().map { GitHub.Label(name: $0) }
            nextPage = nil
            return
        }
        do {
            while let page = nextPage {
                let response = try await load(page)
                try Task.checkCancellation()
                guard response.nextPage.map({ $0 > page }) ?? true else {
                    throw URLError(.cannotParseResponse)
                }
                var catalog = Dictionary(uniqueKeysWithValues: (labels ?? []).map { ($0.name, $0) })
                for label in response.labels {
                    catalog[label.name] = label
                }
                for name in initial where catalog[name] == nil {
                    catalog[name] = GitHub.Label(name: name)
                }
                labels = catalog.values.sorted {
                    $0.name.localizedStandardCompare($1.name) == .orderedAscending
                }
                nextPage = response.nextPage
            }
        } catch {
            if !Task.isCancelled {
                loadFailure = ErrorText(error) ?? ErrorText(summary: error.localizedDescription)
            }
        }
    }

    private func apply() async {
        guard !applying else { return }
        applying = true
        defer { applying = false }
        failure = nil
        do {
            try await confirm(selection)
            dismiss()
        } catch {
            failure = ErrorText(error) ?? ErrorText(summary: error.localizedDescription)
        }
    }

    private func color(_ hex: String?) -> Color {
        guard let hex, hex.count == 6, let rgb = UInt32(hex, radix: 16) else { return Theme.inkDim }
        return Color(
            red: Double((rgb >> 16) & 0xFF) / 255,
            green: Double((rgb >> 8) & 0xFF) / 255,
            blue: Double(rgb & 0xFF) / 255
        )
    }
}

struct GitHubLabelError: LocalizedError {
    let message: String

    init(_ message: String) {
        self.message = message
    }

    var errorDescription: String? {
        message
    }
}
