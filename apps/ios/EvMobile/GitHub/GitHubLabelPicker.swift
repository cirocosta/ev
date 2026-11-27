import EvKit
import SwiftUI

/// One visit owns its selections until the caller accepts them.
struct GitHubLabelPicker: View {
    private static let visiblePageSize = 100
    let confirmTitle: LocalizedStringKey
    let load: (Int) async throws -> GitHub.LabelPage
    let confirm: (Set<String>) async throws -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var selection: Set<String>
    @State private var catalog: GitHub.LabelCatalog
    @State private var result: (query: String, matches: GitHub.LabelMatches)?
    @State private var visibleLimit = Self.visiblePageSize
    @State private var canConfirm: Bool
    @State private var query = ""
    @State private var revision = 0
    @State private var nextPage: Int?
    @State private var retry = 0
    @State private var loadFailure: ErrorText?
    @State private var failure: ErrorText?
    @State private var applying = false

    init(
        selected: Set<String>, confirmTitle: LocalizedStringKey, onlySelected: Bool = false,
        load: @escaping (Int) async throws -> GitHub.LabelPage, confirm: @escaping (Set<String>) async throws -> Void
    ) {
        self.confirmTitle = confirmTitle
        self.load = load
        self.confirm = confirm
        _selection = State(initialValue: selected)
        _catalog = State(initialValue: GitHub.LabelCatalog(selected: selected))
        _canConfirm = State(initialValue: onlySelected || !selected.isEmpty)
        _nextPage = State(initialValue: onlySelected ? nil : 1)
    }

    private struct Search: Equatable {
        let query: String
        let revision: Int
        let limit: Int
    }

    private var search: Search {
        Search(query: query, revision: revision, limit: visibleLimit)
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
                if let result {
                    if result.matches.labels.isEmpty, result.query == query, nextPage == nil {
                        if query.isEmpty {
                            ContentUnavailableView("No Labels", systemImage: "tag")
                        } else {
                            ContentUnavailableView.search(text: query)
                        }
                    }
                    ForEach(result.matches.labels) { label in
                        row(label)
                    }
                    if result.matches.more, result.query == query {
                        Button("Show More Labels") { visibleLimit += Self.visiblePageSize }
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
            .onChange(of: query) { visibleLimit = Self.visiblePageSize }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(applying)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(confirmTitle) { Task { await apply() } }
                        .disabled(!canConfirm || applying)
                        .accessibilityIdentifier("confirm-github-labels")
                }
            }
        }
        .interactiveDismissDisabled(applying)
        .task(id: retry) { await reload() }
        .task(id: search) { [search] in
            guard let latest = try? await catalog.matches(search.query, limit: search.limit),
                  !Task.isCancelled, search == self.search
            else { return }
            result = (search.query, latest)
        }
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
        do {
            while let page = nextPage {
                let response = try await load(page)
                try Task.checkCancellation()
                guard response.nextPage.map({ $0 > page }) ?? true else {
                    throw URLError(.cannotParseResponse)
                }
                await catalog.append(response.labels)
                try Task.checkCancellation()
                revision += 1
                canConfirm = true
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
