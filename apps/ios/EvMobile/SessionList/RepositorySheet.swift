import EvKit
import SwiftUI

/// The remembered checkouts, most recently used first.
struct RecentRepositories {
    let entries: [EvClient.Repository]

    init(_ stored: String) {
        var seen: Set<EvClient.Repository> = []
        entries = stored.split(separator: "\n").compactMap { line in
            let parts = line.split(separator: "#", maxSplits: 1).map(String.init)
            guard parts.count == 2 else { return nil }
            let repository = EvClient.Repository(url: parts[0], branch: parts[1])
            return seen.insert(repository).inserted ? repository : nil
        }
    }

    func recording(_ repository: EvClient.Repository) -> String {
        // A pull request belongs to one task, so remember reusable checkouts.
        let ordered = repository.pullRequest == nil ? [repository] + entries.filter { $0 != repository } : entries
        return ordered.prefix(8).map { "\($0.url)#\($0.branch)" }.joined(separator: "\n")
    }
}

/// Names a repository to start sessions from.
struct RepositorySheet: View {
    var recent: [EvClient.Repository] = []
    let add: (EvClient.Repository) -> Void
    @State private var url = ""
    @State private var branch = "main"
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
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
                } footer: {
                    Text(EvClient.Repository.pull(url) == nil ? Self.branchNote : Self.pullNote)
                }
                .listRowBackground(Theme.raised)
                if url.isEmpty, !recent.isEmpty {
                    Section("Recent Repositories") {
                        ForEach(recent.prefix(4), id: \.self) { repository in
                            Button {
                                add(repository)
                                dismiss()
                            } label: {
                                Label(repository.label, systemImage: "clock")
                            }
                        }
                    }
                    .listRowBackground(Theme.raised)
                }
            }
            // the keyboard follows a drag down and goes, as in Messages.
            .scrollDismissesKeyboard(.interactively)
            .paper()
            .navigationTitle("Add Repository")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add") {
                        add(EvClient.Repository.pull(url)
                            ?? EvClient.Repository(url: endpoint, branch: branch.trimmingCharacters(in: .whitespaces)))
                        dismiss()
                    }
                    .disabled(EvClient.Repository.pull(url) == nil
                        && (endpoint.isEmpty || branch.trimmingCharacters(in: .whitespaces).isEmpty))
                }
            }
        }
        .presentationDetents([.medium])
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
