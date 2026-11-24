import EvKit
import SwiftUI

/// Names a repository to start sessions from.
struct RepositorySheet: View {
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
                    TextField("Branch", text: $branch)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("repository-branch")
                } footer: {
                    Text(
                        "Each session gets its own checkout of the branch. The machine needs access to the repository."
                    )
                }
                .listRowBackground(Theme.raised)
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
                        add(EvClient.Repository(url: endpoint, branch: branch.trimmingCharacters(in: .whitespaces)))
                        dismiss()
                    }
                    .disabled(endpoint.isEmpty || branch.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
        .presentationDetents([.medium])
    }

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
