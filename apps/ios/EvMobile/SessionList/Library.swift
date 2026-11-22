import EvKit
import SwiftUI

/// The library: all sessions, then each project's, then the machines
/// they run on, which matter least: they are only where things run.
struct Library: View {
    @Environment(AppModel.self) private var app
    let model: SessionsModel
    @State private var adding = false
    @State private var removeError: String?
    /// The machine whose removal waits for a confirmation.
    @State private var removing: URL?
    /// Projects are not folders: a session's folder has that symbol.
    static let projectSymbol = "square.stack.3d.up"

    var body: some View {
        List {
            Section {
                NavigationLink(value: Route.sessions(.all)) {
                    LabeledContent {
                        if !model.attention.isEmpty {
                            Text("\(model.attention.count)").foregroundStyle(Theme.waiting)
                        }
                    } label: {
                        Label("All Sessions", systemImage: "tray.full")
                    }
                }
                .listRowBackground(Theme.raised)
            }
            if !model.projectNamesAcross.isEmpty {
                Section("Projects") {
                    ForEach(model.projectNamesAcross, id: \.self) { name in
                        NavigationLink(value: Route.sessions(.project(name))) {
                            LabeledContent {
                                let count = model.sessions.count { $0.projectName == name }
                                if count > 0 {
                                    Text("\(count)").monospacedDigit()
                                }
                            } label: {
                                Label(name, systemImage: Self.projectSymbol)
                            }
                        }
                        .listRowBackground(Theme.raised)
                    }
                }
            }
            Section("Machines") {
                ForEach(Array(model.machines.enumerated()), id: \.element.id) { i, machine in
                    NavigationLink(value: Route.sessions(.machine(machine.id))) {
                        MachineCard(machine: machine, name: model.label(i))
                    }
                    .listRowBackground(Theme.raised)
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
                    .listRowBackground(Theme.raised)
            }
        }
        .scrollContentBackground(.hidden)
        .background(Theme.background)
        .navigationTitle("ev")
        .sheet(isPresented: $adding) {
            ConnectView { adding = false }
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
                do { try app.remove(url) } catch { removeError = error.localizedDescription }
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
            Text(removeError ?? "")
        }
    }
}

struct MachineCard: View {
    let machine: Machine
    let name: String
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // three stats do not fit one line at accessibility sizes.
        let stats = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
            : AnyLayout(HStackLayout(spacing: 12))
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline) {
                Text(name).font(.body.weight(.medium))
                Spacer()
                reachability.font(.subheadline)
            }
            Text(detail)
                .font(.subheadline)
                .foregroundStyle(Theme.inkDim)
            if let host = machine.info?.host, host.cpus > 0 {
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
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private var reachability: some View {
        if machine.error != nil {
            // say since when, rather than show stale rows as if current.
            Text(machine.lastSeen.map { "Unreachable since \($0.formatted(date: .omitted, time: .shortened))" }
                ?? "Unreachable")
                .foregroundStyle(Theme.failed)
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
        guard let host = machine.info?.host, host.cpus > 0 else { return sessions }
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
