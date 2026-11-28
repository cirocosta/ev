import EvKit
import Foundation
import SwiftUI

/// The remembered checkouts, most recently used first.
struct RecentRepositories {
    let entries: [EvClient.Repository]

    init(_ stored: String) {
        let saved: [EvClient.Repository] = stored.split(separator: "\n").compactMap { line in
            let parts = line.split(separator: "#", maxSplits: 1).map(String.init)
            return parts.count == 2 ? EvClient.Repository(url: parts[0], branch: parts[1]) : nil
        }
        entries = Self.distinct(saved)
    }

    func recording(_ repository: EvClient.Repository) -> String {
        // A pull request belongs to one task, so remember reusable checkouts.
        let ordered = repository.pullRequest == nil ? Self.distinct([repository] + entries) : entries
        return ordered.prefix(8).map { "\($0.url)#\($0.branch)" }.joined(separator: "\n")
    }

    static func distinct(_ repositories: [EvClient.Repository]) -> [EvClient.Repository] {
        var seen: Set<EvClient.Repository> = []
        return repositories.filter { seen.insert(identity($0)).inserted }
    }

    static func selecting(
        _ repository: EvClient.Repository,
        in selected: [EvClient.Repository]
    ) -> [EvClient.Repository] {
        let key = identity(repository)
        guard let position = selected.firstIndex(where: { identity($0) == key }) else {
            return selected + [repository]
        }
        var updated = selected
        updated[position] = repository
        return updated
    }

    /// Older issue actions added a slash to plain GitHub clone URLs.
    /// Compare their identity without rewriting the saved checkout address.
    static func identity(_ repository: EvClient.Repository) -> EvClient.Repository {
        guard repository.pullRequest == nil, repository.url.hasSuffix("/"), let address = URL(string: repository.url),
              address.scheme == "https", address.host() == "github.com", address.port == nil,
              address.user() == nil, address.password() == nil, address.query() == nil, address.fragment() == nil,
              address.path().split(separator: "/").count == 2
        else { return repository }
        return EvClient.Repository(url: String(repository.url.dropLast()), branch: repository.branch)
    }
}

/// The inputs a session starts from, as the sheet edits them: nothing
/// reaches the page until Done, so Cancel or a swipe leaves it as it was.
struct RepositoryStage: Equatable {
    private(set) var selected: [EvClient.Repository]

    init(_ selected: [EvClient.Repository]) {
        self.selected = selected
    }

    func contains(_ repository: EvClient.Repository) -> Bool {
        let key = RecentRepositories.identity(repository)
        return selected.contains { RecentRepositories.identity($0) == key }
    }

    mutating func add(_ repository: EvClient.Repository) {
        selected = RecentRepositories.selecting(repository, in: selected)
    }

    mutating func remove(_ repository: EvClient.Repository) {
        let key = RecentRepositories.identity(repository)
        selected.removeAll { RecentRepositories.identity($0) == key }
    }

    mutating func toggle(_ repository: EvClient.Repository) {
        if contains(repository) {
            remove(repository)
        } else {
            add(repository)
        }
    }

    /// The recents a search names, by label or address.
    static func matching(_ recent: [EvClient.Repository], _ query: String) -> [EvClient.Repository] {
        let words = query.trimmingCharacters(in: .whitespaces)
        guard !words.isEmpty else { return recent }
        return recent
            .filter {
                $0.label.localizedCaseInsensitiveContains(words) || $0.url.localizedCaseInsensitiveContains(words)
            }
    }
}

/// Chooses the repositories a session starts from: what is selected for
/// it, pull requests included, each removable; recent checkouts to pick
/// from; and an address to add (#1682). A sheet rather than a menu: a
/// menu kept open for several picks covered the chips and took their taps.
struct RepositorySheet: View {
    let recent: [EvClient.Repository]
    let apply: ([EvClient.Repository]) -> Void
    @State private var stage: RepositoryStage
    @State private var search = ""
    @State private var url = ""
    @State private var branch = "main"
    @Environment(\.dismiss) private var dismiss

    init(
        selected: [EvClient.Repository], recent: [EvClient.Repository],
        apply: @escaping ([EvClient.Repository]) -> Void
    ) {
        self.recent = recent
        self.apply = apply
        _stage = State(initialValue: RepositoryStage(selected))
    }

    var body: some View {
        NavigationStack {
            Form {
                selectedSection
                // recents before the address: picking is the common case,
                // and the medium sheet shows them without a scroll.
                if !recent.isEmpty {
                    Section("Recents") {
                        let shown = RepositoryStage.matching(recent, search)
                        ForEach(shown, id: \.self) { repository in
                            Button { withAnimation(.snappy) { stage.toggle(repository) } } label: {
                                HStack {
                                    Label(repository.label, systemImage: "clock")
                                        .foregroundStyle(Theme.ink)
                                    Spacer()
                                    if stage.contains(repository) {
                                        Image(systemName: "checkmark").foregroundStyle(.tint)
                                    }
                                }
                            }
                            .accessibilityAddTraits(stage.contains(repository) ? .isSelected : [])
                            .accessibilityIdentifier("repository-recent")
                        }
                        if shown.isEmpty {
                            Text("No recent repository matches.").foregroundStyle(Theme.inkDim)
                        }
                    }
                    .listRowBackground(Theme.raised)
                }
                addSection
            }
            .searchable(text: $search, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search Recents")
            // the keyboard follows a drag down and goes, as in Messages.
            .scrollDismissesKeyboard(.interactively)
            .paper()
            .navigationTitle("Repositories")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") {
                        // an address typed but not added still counts.
                        var final = stage
                        if let typed {
                            final.add(typed)
                        }
                        apply(final.selected)
                        dismiss()
                    }
                    .accessibilityIdentifier("repository-done")
                }
            }
        }
        .presentationDetents([.medium, .large])
    }

    private var selectedSection: some View {
        Section {
            if stage.selected.isEmpty {
                Text("None: the session gets a folder of its own.")
                    .foregroundStyle(Theme.inkDim)
            }
            ForEach(stage.selected, id: \.self) { repository in
                HStack {
                    Label(
                        repository.label,
                        systemImage: repository.pullRequest == nil ? "arrow.triangle.branch" : "arrow.triangle.pull"
                    )
                    Spacer()
                    Button("Remove", role: .destructive) {
                        withAnimation(.snappy) { stage.remove(repository) }
                    }
                    .buttonStyle(.borderless)
                    .accessibilityLabel("Remove \(repository.label)")
                }
                .accessibilityIdentifier("repository-selected")
            }
        } header: {
            Text("Selected for this session")
        }
        .listRowBackground(Theme.raised)
    }

    private var addSection: some View {
        Section {
            TextField("github.com/owner/name", text: $url)
                .keyboardType(.URL)
                .textContentType(.URL)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .accessibilityIdentifier("repository-url")
            if let pull = EvClient.Repository.pull(url) {
                // the address alone selects the revision.
                Label(pull.label, systemImage: "arrow.triangle.pull")
                    .accessibilityIdentifier("repository-pull")
            } else {
                TextField("Branch", text: $branch)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("repository-branch")
            }
            Button("Add", systemImage: "plus") {
                guard let typed else { return }
                withAnimation(.snappy) { stage.add(typed) }
                url = ""
                branch = "main"
            }
            .disabled(typed == nil)
            .accessibilityIdentifier("repository-add")
        } header: {
            Text("Add by address")
        } footer: {
            Text(EvClient.Repository.pull(url) == nil ? Self.branchNote : Self.pullNote)
        }
        .listRowBackground(Theme.raised)
    }

    /// The repository the address and branch name, once complete.
    private var typed: EvClient.Repository? {
        if let pull = EvClient.Repository.pull(url) {
            return pull
        }
        let name = branch.trimmingCharacters(in: .whitespaces)
        return endpoint.isEmpty || name.isEmpty ? nil : EvClient.Repository(url: endpoint, branch: name)
    }

    static let branchNote =
        "Each session gets its own checkout of the branch. The machine needs access to the repository."
    static let pullNote = """
    The session gets the pull request's discussion and a checkout of its head. \
    The machine's GitHub settings give it access.
    """

    /// The address as the server takes it: `owner/name` and bare hosts
    /// become HTTPS URLs; SSH forms pass as written.
    private var endpoint: String {
        let raw = url.trimmingCharacters(in: .whitespacesAndNewlines)
        if raw.isEmpty || raw.contains("://") || raw.hasPrefix("git@") {
            return raw
        }
        let path = raw.split(separator: "/").count == 2 ? "github.com/\(raw)" : raw
        return "https://\(path)"
    }
}
