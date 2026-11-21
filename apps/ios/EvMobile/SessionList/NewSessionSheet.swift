import EvKit
import SwiftUI

struct NewSessionSheet: View {
    let machines: [Machine]
    let directories: [Directory]
    let created: (SessionRef) -> Void

    @State private var server: URL?
    @State private var cwd = ""
    @State private var permissions = "full-access"
    @State private var working = false
    @State private var error: String?

    init(machines: [Machine], scope: URL?, directories: [Directory], created: @escaping (SessionRef) -> Void) {
        self.machines = machines
        self.directories = directories
        self.created = created
        // creating from one machine's list starts on that machine.
        _server = State(initialValue: scope ?? machines.first?.id)
    }

    private var machine: Machine? {
        machines.first { $0.id == server } ?? machines.first
    }

    /// Recent checkouts on the chosen machine: a path means nothing on
    /// another one.
    private var shortcuts: [Directory] {
        directories.filter { $0.server == machine?.id }
    }

    private var home: String {
        machine?.info?.host?.dir ?? ""
    }

    var body: some View {
        NavigationStack {
            Form {
                if machines.count > 1 {
                    Picker("Machine", selection: $server) {
                        ForEach(machines) { Text($0.name).tag(Optional($0.id)) }
                    }
                    .onChange(of: server) { cwd = shortcuts.first?.path ?? home }
                }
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
                    if !shortcuts.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack {
                                ForEach(shortcuts, id: \.path) { d in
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
                    cwd = shortcuts.first?.path ?? home
                }
            }
        }
    }

    private func create() async {
        working = true
        defer { working = false }
        do {
            guard let machine else { return }
            let s = try await machine.client.createSession(cwd: cwd, permissions: permissions)
            created(SessionRef(server: machine.id, id: s.id))
        } catch {
            self.error = error.localizedDescription
        }
    }
}

struct Directory: Hashable {
    var path: String
    var name: String
    var server: URL?
}
