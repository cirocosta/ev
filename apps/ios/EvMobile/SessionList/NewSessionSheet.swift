import EvKit
import SwiftUI

struct NewSessionSheet: View {
    let client: EvClient
    let directories: [Directory]
    let home: String
    let created: (String) -> Void

    @State private var cwd = ""
    @State private var permissions = "full-access"
    @State private var working = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section("Working directory") {
                    HStack {
                        TextField("/path/on/the/server", text: $cwd)
                            .font(.body.monospaced())
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                        if !cwd.isEmpty {
                            Button("Clear directory", systemImage: "xmark.circle.fill") { cwd = "" }
                                .labelStyle(.iconOnly)
                                .foregroundStyle(.tertiary)
                                .buttonStyle(.borderless)
                        }
                    }
                    if !directories.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack {
                                ForEach(directories, id: \.path) { d in
                                    Button(d.name) { cwd = d.path }
                                        .buttonStyle(.glass)
                                        .controlSize(.small)
                                }
                            }
                        }
                    }
                }
                Section {
                    // full access is how sessions normally run; the others
                    // stay one tap away for the rare session that needs them.
                    Picker("Permissions", selection: $permissions) {
                        Text("Full access").tag("full-access")
                        Text("Ask before acting").tag("ask")
                        Text("Read only").tag("read-only")
                    }
                    .pickerStyle(.menu)
                }
                if let error {
                    Text(error).foregroundStyle(Theme.failed)
                }
            }
            .navigationTitle("New session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button {
                        Task { await create() }
                    } label: {
                        if working {
                            ProgressView()
                        } else {
                            Text("Create")
                        }
                    }
                    .disabled(cwd.isEmpty || working)
                }
            }
            .onAppear {
                if cwd.isEmpty {
                    cwd = directories.first?.path ?? home
                }
            }
        }
    }

    private func create() async {
        working = true
        defer { working = false }
        do {
            let s = try await client.createSession(cwd: cwd, permissions: permissions)
            created(s.id)
        } catch {
            self.error = error.localizedDescription
        }
    }
}

struct Directory: Hashable {
    var path: String
    var name: String
}
