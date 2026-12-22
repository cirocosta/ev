import EvKit
import SwiftUI

/// Keep the placement choices together at accessibility sizes, with
/// Model directly available.
struct NewSessionChoices<Repository: View, Model: View>: View {
    let fleet: SessionsModel
    let target: URL?
    @Binding var project: StartProject
    @Binding var machine: URL?
    let repositoryTitle: String
    @ViewBuilder let repository: () -> Repository
    @ViewBuilder let model: () -> Model
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var addingProject = false

    var body: some View {
        // a chip's tap area is taller than the chip and parts the lines, up
        // to the sizes at which the chip fills it.
        Flow(spacing: Space.item, lineSpacing: typeSize.isAccessibilitySize ? Space.item : 0) {
            if typeSize.isAccessibilitySize {
                Menu {
                    projectPicker
                    repository()
                    if fleet.machines.count > 1 {
                        computerPicker
                    }
                } label: {
                    Chip(fleet.machines.count == 1 ? "Where · \(computerName)" : "Where", symbol: "mappin.and.ellipse")
                }
                .accessibilityValue(location)
                .accessibilityIdentifier("session-where")
            } else {
                projectPicker
                repository()
            }
            model()
            if !typeSize.isAccessibilitySize {
                computerPicker
            }
        }
        .padding(.horizontal, Space.card)
        .tint(.primary)
        .sheet(isPresented: $addingProject) {
            ProjectSheet(model: fleet, preferredMachine: target) { created, server in
                project = StartProject(name: created.name, created: (created, server))
                machine = server
            }
        }
    }

    private var computerName: String {
        if fleet.machines.count == 1 { return fleet.label(0) }
        return fleet.machines.firstIndex { $0.id == machine }.map(fleet.label) ?? "Least busy"
    }

    @ViewBuilder private var computerPicker: some View {
        if fleet.machines.count == 1 {
            Chip(fleet.label(0), symbol: "desktopcomputer", showsMenu: false)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Computer")
                .accessibilityValue(fleet.label(0))
                .accessibilityIdentifier("computer-assigned")
        } else if fleet.machines.count > 1 {
            Menu {
                Picker("Computer", selection: $machine) {
                    Text("Least busy").tag(URL?.none)
                    ForEach(Array(fleet.machines.enumerated()), id: \.element.id) { i, m in
                        Text(fleet.label(i)).tag(Optional(m.id))
                    }
                }
            } label: {
                Chip(computerName, symbol: "desktopcomputer")
            }
        }
    }

    private var projectPicker: some View {
        Menu {
            Picker("Project", selection: $project.name) {
                Text("No project").tag(String?.none)
                ForEach(fleet.projectNamesAcross, id: \.self) { Text($0).tag(Optional($0)) }
            }
            Button("New Project…", systemImage: "plus") { addingProject = true }
        } label: {
            Chip(project.name ?? "No project", symbol: Library.projectSymbol)
        }
    }

    private var location: String {
        [project.name ?? "No project", repositoryTitle, computerName].joined(separator: " · ")
    }
}
