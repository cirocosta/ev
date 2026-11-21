import EvKit
import SwiftUI

@MainActor @Observable
final class SessionsModel {
    let client: EvClient
    private(set) var sessions: [SessionInfo] = []
    private(set) var loaded = false
    var error: String?
    private var projectNames: [String: String] = [:]

    init(client: EvClient) {
        self.client = client
    }

    func refresh() async {
        do {
            if projectNames.isEmpty, let projects = try? await client.projects() {
                projectNames = Dictionary(projects.map { ($0.id, $0.name) }, uniquingKeysWith: { a, _ in a })
            }
            let all = try await client.sessions().map { s in
                var s = s
                s.projectName = projectNames[s.projectID] ?? ""
                return s
            }
            sessions = all.filter { !$0.archived && $0.parent == nil && $0.status != "closed" }
                .sorted { ($0.updatedDate ?? .distantPast) > ($1.updatedDate ?? .distantPast) }
            error = nil
        } catch {
            if !(error is CancellationError) {
                self.error = error.localizedDescription
            }
        }
        loaded = true
    }

    /// Polls while the list shows; the list route is cheap and has no stream.
    func poll() async {
        while !Task.isCancelled {
            await refresh()
            try? await Task.sleep(for: .seconds(3))
        }
    }

    var attention: [SessionInfo] {
        sessions.filter(\.needsAttention)
    }

    var running: [SessionInfo] {
        sessions.filter { $0.status == "running" || $0.status == "provisioning" }
    }

    var rest: [SessionInfo] {
        sessions.filter { !$0.needsAttention && $0.status != "running" && $0.status != "provisioning" }
    }

    /// Recently used working directories, for a new session.
    /// Recently used checkouts, for a new session. A general chat's
    /// directory belongs to that chat, so it is left out.
    var recentDirectories: [Directory] {
        var seen = Set<String>()
        return sessions.filter { !$0.general && !$0.cwd.isEmpty && seen.insert($0.cwd).inserted }
            .prefix(8).map { Directory(path: $0.cwd, name: $0.place) }
    }

    func interrupt(_ s: SessionInfo) async {
        do {
            try await client.commandClaiming(s.id, .interrupt(turn: s.turn))
            await refresh()
        } catch {
            self.error = error.localizedDescription
        }
    }

    func archive(_ s: SessionInfo) async {
        sessions.removeAll { $0.id == s.id }
        do { try await client.archive(s.id) } catch { self.error = error.localizedDescription }
        await refresh()
    }
}

struct SessionsView: View {
    @Environment(AppModel.self) private var app
    @State private var model: SessionsModel
    @State private var path: [String] = []
    @State private var search = ""
    @State private var creating = false

    init(client: EvClient) {
        _model = State(initialValue: SessionsModel(client: client))
    }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if let error = model.error {
                    Label(error, systemImage: "wifi.exclamationmark")
                        .font(.callout)
                        .foregroundStyle(.orange)
                        .listRowBackground(Color.clear)
                }
                section("Needs you", filtered(model.attention))
                section("Running", filtered(model.running))
                section("Recent", filtered(model.rest))
            }
            .listStyle(.insetGrouped)
            .overlay { emptyState }
            .navigationTitle(app.info?.name.isEmpty == false ? app.info!.name : "Sessions")
            .searchable(text: $search, prompt: "Search sessions")
            .refreshable { await model.refresh() }
            .navigationDestination(for: String.self) { id in
                SessionView(client: model.client, id: id, initial: model.sessions.first { $0.id == id })
            }
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Menu {
                        if let info = app.info {
                            Text("\(info.name.isEmpty ? "ev server" : info.name) · \(info.build)")
                        }
                        Text(model.client.endpoint.baseURL.absoluteString)
                        Button("Disconnect", systemImage: "xmark.circle", role: .destructive) { app.disconnect() }
                    } label: {
                        Image(systemName: "server.rack")
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button("New session", systemImage: "square.and.pencil") { creating = true }
                }
            }
            .sheet(isPresented: $creating) {
                NewSessionSheet(
                    client: model.client,
                    directories: model.recentDirectories,
                    home: app.info?.host?.dir ?? ""
                ) { id in
                    creating = false
                    Task {
                        await model.refresh()
                        path.append(id)
                    }
                }
                .presentationDetents([.medium, .large])
            }
        }
        .task { await app.refreshInfo() }
        .task { await model.poll() }
        .onAppear {
            // for development: open a session at launch.
            if path.isEmpty, let id = ProcessInfo.processInfo.environment["EV_OPEN"] {
                path = [id]
            }
        }
    }

    private func filtered(_ list: [SessionInfo]) -> [SessionInfo] {
        let q = search.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { return list }
        return list
            .filter { $0.displayTitle.localizedCaseInsensitiveContains(q) || $0.cwd.localizedCaseInsensitiveContains(q)
            }
    }

    @ViewBuilder
    private func section(_ title: String, _ list: [SessionInfo]) -> some View {
        if !list.isEmpty {
            Section(title) {
                ForEach(list) { s in
                    NavigationLink(value: s.id) { SessionRow(session: s) }
                        .contextMenu {
                            if s.status == "running", !s.turn.isEmpty {
                                Button("Stop turn", systemImage: "stop.circle", role: .destructive) {
                                    Task { await model.interrupt(s) }
                                }
                            }
                            Button("Copy session ID", systemImage: "doc.on.doc") {
                                UIPasteboard.general.string = s.id
                            }
                        }
                        .swipeActions(edge: .trailing) {
                            Button("Archive", systemImage: "archivebox", role: .destructive) {
                                Task { await model.archive(s) }
                            }
                        }
                }
            }
        }
    }

    @ViewBuilder
    private var emptyState: some View {
        if !model.loaded {
            ProgressView()
        } else if model.sessions.isEmpty {
            ContentUnavailableView {
                Label("No sessions", systemImage: "bubble.left.and.text.bubble.right")
            } description: {
                Text("Start one here or from the ev CLI.")
            } actions: {
                Button("New session") { creating = true }
                    .buttonStyle(.glassProminent)
            }
        }
    }
}

struct SessionRow: View {
    let session: SessionInfo

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                // a dot only when something happens: idle needs no mark.
                if session.status == "running" || session.status == "provisioning" || session.needsAttention {
                    StatusDot(status: session.status)
                        .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 4 }
                }
                Text(session.displayTitle)
                    .lineLimit(2)
                Spacer(minLength: 8)
                if let date = session.updatedDate {
                    Text(Self.when(date))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }
            Text(subtitle)
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .lineLimit(2)
        }
        .padding(.vertical, 2)
    }

    private var subtitle: String {
        guard let detail else { return session.place }
        return "\(session.place) · \(detail)"
    }

    /// The time for today, as Mail shows it; the day otherwise.
    static func when(_ date: Date) -> String {
        if Calendar.current.isDateInToday(date) {
            return date.formatted(date: .omitted, time: .shortened)
        }
        if Calendar.current.isDateInYesterday(date) {
            return "Yesterday"
        }
        return date.formatted(.dateTime.month(.abbreviated).day())
    }

    private var detail: String? {
        if let a = session.approval {
            return "Wants to \(a.tool): \(a.effect)"
        }
        if let q = session.question?.questions.first {
            return "Asks: \(q.question)"
        }
        if session.status == "running", !session.activity.isEmpty {
            return session.activity.sentenceCased
        }
        return nil
    }
}

struct StatusDot: View {
    let status: String

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 9, height: 9)
            .overlay {
                if status == "running" {
                    Circle().stroke(color.opacity(0.5), lineWidth: 2)
                        .scaleEffect(1.9)
                        .phaseAnimator([0.0, 1.0]) { view, phase in
                            view.opacity(1 - phase).scaleEffect(0.6 + phase * 0.6)
                        } animation: { _ in .easeOut(duration: 1.2) }
                }
            }
            .accessibilityLabel(status)
    }

    private var color: Color {
        switch status {
        case "running", "provisioning": .blue
        case "approval", "question": .orange
        case "closed": .gray
        default: .green
        }
    }
}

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
                    Text(error).foregroundStyle(.red)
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
