import EvKit
import SwiftUI

/// A project name can group sessions across machines. A project just created
/// here also keeps its exact identity on the machine that created it.
struct StartProject {
    var name: String?
    var created: (definition: Project, server: URL)?

    @MainActor func candidates(in model: SessionsModel) -> [Machine] {
        let reachable = model.machines.filter { $0.error == nil }
        guard let name else { return reachable }
        let matching = reachable.filter { machine in model.projects(on: machine.id).contains { $0.name == name } }
        return matching.isEmpty ? reachable : matching
    }

    @MainActor func id(in model: SessionsModel, on server: URL, machineName: String) throws -> String? {
        guard let name else { return nil }
        let choices = model.projects(on: server)
        let match: Project? = if let created, created.server == server, created.definition.name == name {
            choices.first { $0 == created.definition }
        } else {
            choices.first { $0.name == name }
        }
        guard let match else {
            throw StartRefusal("\(machineName) does not have the project \(name). Choose another machine or project.")
        }
        return match.id
    }
}

struct StartProjectPicker: View {
    let model: SessionsModel
    let target: URL?
    @Binding var project: StartProject
    @Binding var machine: URL?
    @State private var adding = false

    var body: some View {
        Menu {
            Picker("Project", selection: $project.name) {
                Text("No project").tag(String?.none)
                ForEach(model.projectNamesAcross, id: \.self) { Text($0).tag(Optional($0)) }
            }
            Button("New Project…", systemImage: "plus") { adding = true }
        } label: {
            Chip(project.name ?? "No project", symbol: Library.projectSymbol)
        }
        .sheet(isPresented: $adding) {
            ProjectSheet(model: model, preferredMachine: target) { created, server in
                project = StartProject(name: created.name, created: (created, server))
                machine = server
            }
        }
    }
}

/// Creates a project on one paired machine.
struct ProjectSheet: View {
    private struct Creation {
        let server: URL
        let name: String
        let id = EvID.make()
    }

    let model: SessionsModel
    var preferredMachine: URL?
    var onCreated: (Project, URL) -> Void = { _, _ in }

    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var choice: URL?
    @State private var attempt: Creation?
    @State private var creating = false
    @State private var error: String?
    @FocusState private var nameFocused: Bool

    private var machines: [(offset: Int, element: Machine)] {
        model.machines.enumerated().filter { $0.element.info != nil && $0.element.error == nil }
    }

    private var server: URL? {
        let available = machines.map(\.element.id)
        return choice ?? preferredMachine.flatMap { available.contains($0) ? $0 : nil } ?? available.first
    }

    private var title: String {
        name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var isAvailable: Bool {
        machines.contains { $0.element.id == server }
    }

    private var duplicate: Bool {
        model.projects(on: server).contains { $0.name == title && $0.id != attempt?.id }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Project name", text: $name)
                        .multilineTextAlignment(.leading)
                        .focused($nameFocused)
                        .accessibilityIdentifier("project-name")
                    if machines.count > 1 || (!machines.isEmpty && !isAvailable) {
                        Picker("Machine", selection: Binding(get: { server }, set: { choice = $0 })) {
                            if !isAvailable {
                                Text("Unavailable").tag(server)
                            }
                            ForEach(machines, id: \.element.id) { i, machine in
                                Text(model.label(i)).tag(Optional(machine.id))
                            }
                        }
                    }
                } footer: {
                    if duplicate {
                        Text("This machine already has a project with this name.")
                    } else if let error {
                        Text(error).foregroundStyle(Theme.failed)
                    } else if machines.isEmpty {
                        Text("Connect to a machine to create a project.")
                    }
                }
                .listRowBackground(Theme.raised)
                .disabled(creating)
            }
            .paper()
            .navigationTitle("New Project")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(creating)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Create") { Task { await create() } }
                        .disabled(creating || title.isEmpty || !isAvailable || duplicate)
                }
            }
        }
        .onAppear { nameFocused = true }
        .interactiveDismissDisabled(creating)
    }

    private func create() async {
        guard !creating, let server, isAvailable, !title.isEmpty, !duplicate else { return }
        let name = title
        if attempt?.server != server || attempt?.name != name {
            attempt = Creation(server: server, name: name)
        }
        guard let attempt else { return }
        choice = server
        creating = true
        error = nil
        defer { creating = false }
        do {
            let project = try await model.createProject(id: attempt.id, name: name, on: server)
            onCreated(project, server)
            dismiss()
        } catch {
            self.error = ErrorText(error)?.summary ?? error.localizedDescription
        }
    }
}
