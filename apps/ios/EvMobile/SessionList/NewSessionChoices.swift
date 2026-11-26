import EvKit
import SwiftUI

/// Keep the placement choices together at accessibility sizes, with
/// Model directly available.
struct NewSessionChoices<Repository: View, Model: View, Computer: View>: View {
    let fleet: SessionsModel
    let target: URL?
    @Binding var project: StartProject
    @Binding var machine: URL?
    let repositoryTitle: String
    let computerName: String
    @ViewBuilder let repository: () -> Repository
    @ViewBuilder let model: () -> Model
    @ViewBuilder let computer: () -> Computer
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var addingProject = false

    var body: some View {
        Flow(spacing: Space.item, lineSpacing: 0) {
            if typeSize.isAccessibilitySize {
                Menu {
                    projectPicker
                    repository()
                    if fleet.machines.count > 1 {
                        computer()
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
                computer()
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
