import EvKit
import SwiftUI

/// Where a new session runs, as one menu: at accessibility sizes the four
/// chips took a line each and pushed the composer down (#1678). It names
/// the choice, and holds the same four choices, each a submenu.
struct WhereMenu: View {
    let model: SessionsModel
    @Binding var machine: URL?
    @Binding var project: String?
    @Binding var place: Workplace
    /// Recent folders on the machine the session would run on.
    let shortcuts: [Directory]
    let repositories: [EvClient.Repository]
    /// The chosen machine, as the page names it.
    let machineName: String
    @Binding var addingRepository: Bool

    var body: some View {
        Menu {
            Picker(selection: $machine) {
                Text("Least busy").tag(URL?.none)
                ForEach(Array(model.machines.enumerated()), id: \.element.id) { i, m in
                    Text(model.label(i)).tag(Optional(m.id))
                }
            } label: {
                Label("Machine", systemImage: "desktopcomputer")
            }
            .pickerStyle(.menu)
            Picker(selection: $project) {
                Text("No project").tag(String?.none)
                ForEach(model.projectNamesAcross, id: \.self) { Text($0).tag(Optional($0)) }
            } label: {
                Label("Project", systemImage: Library.projectSymbol)
            }
            .pickerStyle(.menu)
            // with a repository there is no folder to pick: it has its own.
            if place.chosen.isEmpty {
                Picker(selection: $place) {
                    Text("Own folder").tag(Workplace.ownFolder)
                    ForEach(shortcuts, id: \.path) { d in
                        Text(d.label(among: shortcuts)).tag(Workplace.directory(d.path))
                    }
                } label: {
                    Label("Folder", systemImage: "folder")
                }
                .pickerStyle(.menu)
            }
            Menu {
                ForEach(repositories, id: \.self) { r in
                    Toggle(r.label, isOn: $place.picks(r))
                }
                Button("Add Repository…", systemImage: "plus") { addingRepository = true }
            } label: {
                Label(place.repositoryTitle, systemImage: "arrow.triangle.branch")
            }
            .menuActionDismissBehavior(.disabled)
        } label: {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: "mappin.and.ellipse")
                    .foregroundStyle(Theme.inkDim)
                // the choice in full, over as many lines as it takes.
                Text("Where: \(summary)")
                    .multilineTextAlignment(.leading)
                Image(systemName: "chevron.down")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(Theme.faint)
            }
            .font(.footnote)
            .foregroundStyle(.primary)
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .background(Theme.fillStrong, in: .rect(cornerRadius: Radius.panel))
            .frame(minHeight: 44)
            .contentShape(.rect)
        }
        .accessibilityLabel("Where: \(summary)")
        .padding(.horizontal, 16)
        // context stays neutral, the accent is send's.
        .tint(.primary)
    }

    private var summary: String {
        let at = place.chosen.isEmpty ? place.folderName : place.repositoryTitle
        return [machine == nil ? "Least busy" : machineName, project ?? "No project", at].joined(separator: " · ")
    }
}

extension Workplace {
    /// The folder's name, as its chip says it.
    var folderName: String {
        switch self {
        case .ownFolder, .repositories: "Own folder"
        case let .directory(path): URL(fileURLWithPath: path).lastPathComponent
        }
    }
}

extension Binding<Workplace> {
    /// Whether `repository` is one of the chosen: a session can start
    /// from several, and with none it has its own folder.
    func picks(_ repository: EvClient.Repository) -> Binding<Bool> {
        Binding<Bool> {
            wrappedValue.chosen.contains(repository)
        } set: { on in
            let chosen = wrappedValue.chosen
            let all = on ? chosen + [repository] : chosen.filter { $0 != repository }
            withAnimation(.snappy) { wrappedValue = all.isEmpty ? .ownFolder : .repositories(all) }
        }
    }
}
