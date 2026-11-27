import EvKit
import SwiftUI

/// The library: all sessions, then each project's, then the machines
/// they run on, which matter least: they are only where things run.
struct Library: View {
    @Environment(AppModel.self) private var app
    let model: SessionsModel
    /// Opens the list of sessions, or one session.
    var showSessions: () -> Void = {}
    var open: (SessionRef) -> Void = { _ in }
    @State private var adding = false
    @State private var addingProject = false
    @State private var removeError: ErrorText?
    /// The machine whose removal waits for a confirmation.
    @State private var removing: URL?
    @State private var github = GitHubCatalog()
    /// Projects are not folders: a session's folder has that symbol.
    static let projectSymbol = "square.stack.3d.up"

    /// The person's Jira tickets, from each machine that can read them.
    @ViewBuilder private var jira: some View {
        let readers = model.machines.enumerated().filter {
            $0.element.info?.capabilities.contains(Jira.capability) == true
        }
        if !readers.isEmpty {
            Section("Jira") {
                ForEach(readers, id: \.element.id) { i, machine in
                    NavigationLink(value: JiraRoute.mine(machine.id)) {
                        Label(
                            readers.count == 1 ? "My Tickets" : "My Tickets on \(model.label(i))",
                            systemImage: "ticket"
                        )
                        .foregroundStyle(Theme.ink)
                    }
                    .workItemInsets(top: Space.close, bottom: Space.close)
                    .listRowBackground(Color.clear)
                }
            }
        }
    }

    var body: some View {
        List {
            SessionsSummary(model: model, showSessions: showSessions, open: open)
            Section("Projects") {
                ForEach(model.projectNamesAcross, id: \.self) { name in
                    NavigationLink(value: Route.sessions(.project(name))) {
                        // a project the catalog knows and no session has: none.
                        ProjectRow(name: name, sessions: model.projectCounts[name, default: 0])
                    }
                    .workItemInsets(top: Space.close, bottom: Space.close)
                    .listRowBackground(Color.clear)
                }
                Button("New Project", systemImage: "plus") { addingProject = true }
                    .workItemInsets(top: Space.close, bottom: Space.close)
                    .listRowBackground(Color.clear)
            }
            GitHubSection(model: model, catalog: github)
            jira
            Section("Machines") {
                ForEach(Array(model.machines.enumerated()), id: \.element.id) { i, machine in
                    NavigationLink(value: Route.sessions(.machine(machine.id))) {
                        MachineCard(machine: machine, name: model.label(i), showsMetrics: false)
                    }
                    .summaryRowInsets()
                    .listRowBackground(Color.clear)
                    // pairing again can need the token, so removal is never one
                    // gesture: no full swipe, and a confirmation either way.
                    .swipeActions(allowsFullSwipe: false) {
                        Button("Remove", systemImage: "minus.circle", role: .destructive) { removing = machine.id }
                    }
                    .contextMenu {
                        Button("Remove Machine", systemImage: "minus.circle", role: .destructive) {
                            removing = machine.id
                        }
                    }
                }
                Button("Add Machine", systemImage: "plus") { adding = true }
                    .workItemInsets(top: Space.close, bottom: Space.close)
                    .listRowBackground(Color.clear)
            }
        }
        .listStyle(.plain)
        .listSectionSpacing(Space.block)
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .navigationTitle("Library")
        .navigationBarTitleDisplayMode(.large)
        .task(id: model.machines.map(\.client.endpoint)) { await github.load(model.machines) }
        .sheet(isPresented: $adding) {
            ConnectView { adding = false }
        }
        .sheet(isPresented: $addingProject) {
            ProjectSheet(model: model)
        }
        .confirmationDialog(
            "Remove this machine?",
            isPresented: Binding(
                get: { removing != nil },
                set: {
                    if !$0 {
                        removing = nil
                    }
                }
            ),
            titleVisibility: .visible,
            presenting: removing
        ) { url in
            Button("Remove Machine", role: .destructive) {
                Task {
                    do { try await app.remove(url) } catch { removeError = ErrorText(error) }
                }
            }
        } message: { _ in
            Text("Its sessions keep running there. To add it again you may need its token.")
        }
        .alert("Could not remove the machine", isPresented: Binding(
            get: { removeError != nil },
            set: {
                if !$0 {
                    removeError = nil
                }
            }
        )) {} message: {
            Text(removeError?.whole ?? "")
        }
    }
}

struct MachineCard: View {
    let machine: Machine
    let name: String
    var showsMetrics = true
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // three stats do not fit one line at accessibility sizes.
        let stats = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
            : AnyLayout(HStackLayout(spacing: 12))
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline) {
                Text(name).font(.summaryTitle).foregroundStyle(Theme.ink)
                Spacer()
                reachability.font(.subheadline)
            }
            Text(detail)
                .font(.subheadline)
                .foregroundStyle(Theme.inkDim)
            if showsMetrics, let host = machine.info?.host, host.cpus > 0 {
                stats {
                    stat("CPU", host.cpuPressure)
                    stat("Memory", host.memoryUsed)
                    // a busy processor is a build at work; a full disk fails.
                    stat("Disk", host.diskUsed, warns: true)
                }
                .font(.footnote)
                .monospacedDigit()
            }
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private var reachability: some View {
        if machine.error != nil {
            // say since when, rather than show stale rows as if current.
            Text(machine.lastSeen.map { "Unreachable since \($0.formatted(date: .omitted, time: .shortened))" }
                ?? "Unreachable")
                .foregroundStyle(Theme.failed)
        } else if !showsMetrics, let disk = machine.info?.host?.diskUsed, disk > 0.75 {
            Text("Disk \(disk, format: .percent.precision(.fractionLength(0)))")
                .foregroundStyle(disk > 0.9 ? Theme.failed : Theme.waiting)
        }
        // a machine that answers says nothing: only the abnormal is shown.
    }

    private var detail: String {
        let sessions = switch (machine.waiting, machine.running) {
        case (0, 0): "Quiet"
        case let (0, r): "\(r) running"
        case let (w, 0): needsYou(w)
        case let (w, r): "\(needsYou(w)) · \(r) running"
        }
        guard showsMetrics, let host = machine.info?.host, host.cpus > 0 else { return sessions }
        return "\(sessions) · \(host.cpus) cores"
    }

    /// A share in plain text, tinted only where running high is a problem.
    private func stat(_ label: String, _ value: Double, warns: Bool = false) -> some View {
        Text("\(label) \(value, format: .percent.precision(.fractionLength(0)))")
            .foregroundStyle(warns && value > 0.9 ? AnyShapeStyle(Theme.failed) : warns && value > 0.75
                ? AnyShapeStyle(Theme.waiting) : AnyShapeStyle(Theme.inkDim))
    }
}

/// "1 needs you", "3 need you": one wording wherever the count is said.
func needsYou(_ count: Int) -> String {
    "\(count) need\(count == 1 ? "s" : "") you"
}

/// A project and how many sessions it has, as Mail lists a mailbox: the
/// name gives way, the count keeps its place at the trailing edge. A long
/// name is cut in its middle, where a project's name says least, and
/// never pushes the count under it; at the largest text sizes it may take
/// a second line.
struct ProjectRow: View {
    let name: String
    /// How many sessions it has.
    let sessions: Int
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Space.block) {
            Label {
                Text(name)
                    .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                    .truncationMode(.middle)
            } icon: {
                Image(systemName: Library.projectSymbol)
            }
            Spacer(minLength: 0)
            if sessions > 0 {
                Text("\(sessions)")
                    .monospacedDigit()
                    .foregroundStyle(Theme.inkDim)
                    // the number is never the part that is cut.
                    .layoutPriority(1)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(name)
        .accessibilityValue(sessions > 0 ? "\(sessions) sessions" : "No sessions")
    }
}
