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
            let next = arrange(all.filter { !$0.archived && $0.parent == nil && $0.status != "closed" })
            // an unchanged poll leaves the list alone, so nothing redraws.
            if next != sessions {
                sessions = next
            }
            error = nil
        } catch {
            if !(error is CancellationError) {
                self.error = error.localizedDescription
            }
        }
        loaded = true
    }

    /// While a finger is on the list, rows keep their places and only
    /// their contents change, so nothing jumps out from under a tap.
    var holdingOrder = false {
        didSet {
            if !holdingOrder, oldValue {
                sessions = arrange(sessions)
            }
        }
    }

    /// Newest first; while the order is held, known rows keep their
    /// places and new ones go on top.
    private func arrange(_ list: [SessionInfo]) -> [SessionInfo] {
        let newest = list.sorted { ($0.updatedDate ?? .distantPast) > ($1.updatedDate ?? .distantPast) }
        guard holdingOrder else { return newest }
        let place = Dictionary(uniqueKeysWithValues: sessions.enumerated().map { ($1.id, $0) })
        let known = newest.filter { place[$0.id] != nil }.sorted { place[$0.id]! < place[$1.id]! }
        return newest.filter { place[$0.id] == nil } + known
    }

    var summary: String {
        let (needs, runs) = (attention.count, running.count)
        switch (needs, runs) {
        case (0, 0): return "All quiet"
        case (0, _): return "\(runs) running"
        case (_, 0): return "\(needs) need\(needs == 1 ? "s" : "") you"
        default: return "\(needs) need\(needs == 1 ? "s" : "") you · \(runs) running"
        }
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

    /// Decides the approval the row shows; the server refuses a stale one.
    func decide(_ s: SessionInfo, approved: Bool) async {
        guard let approval = s.approval else { return }
        await run(s, .decide(approval: approval.id, approved: approved))
    }

    /// Answers a one-query question with one of its options.
    func answer(_ s: SessionInfo, option: Int) async {
        guard let question = s.question else { return }
        await run(s, .answer(question: question.id, answers: [Reply(options: [option])]))
    }

    private func run(_ s: SessionInfo, _ command: Command) async {
        do {
            try await client.commandClaiming(s.id, command)
            await refresh()
        } catch {
            self.error = error.localizedDescription
        }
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
                        .foregroundStyle(Theme.waiting)
                        .listRowBackground(Color.clear)
                }
                section("Needs you", filtered(model.attention))
                section("Running", filtered(model.running))
                section("Recent", filtered(model.rest))
            }
            .listStyle(.insetGrouped)
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            .animation(.snappy, value: model.sessions.map(\.id))
            .onScrollPhaseChange { _, phase in
                if phase != .idle {
                    model.holdingOrder = true
                } else {
                    // a moment after the list settles, let it reorder.
                    Task {
                        try? await Task.sleep(for: .seconds(1.5))
                        model.holdingOrder = false
                    }
                }
            }
            .sensoryFeedback(.warning, trigger: model.attention.count) { old, new in new > old }
            .overlay { emptyState }
            .navigationTitle(app.info?.name.isEmpty == false ? app.info!.name : "Sessions")
            .navigationSubtitle(model.loaded ? model.summary : "")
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
                        .listRowBackground(Theme.raised)
                        .contextMenu {
                            decisions(for: s)
                            if s.status == "running", !s.turn.isEmpty {
                                Button("Stop turn", systemImage: "stop.circle", role: .destructive) {
                                    Task { await model.interrupt(s) }
                                }
                            }
                            Button("Copy session ID", systemImage: "doc.on.doc") {
                                UIPasteboard.general.string = s.id
                            }
                        } preview: {
                            SessionPeek(session: s)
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

    /// What a long press can settle without opening the session: an
    /// approval, or a question with one single-choice query.
    @ViewBuilder
    private func decisions(for s: SessionInfo) -> some View {
        if s.approval != nil {
            Button("Approve", systemImage: "checkmark") { Task { await model.decide(s, approved: true) } }
            Button("Deny", systemImage: "xmark", role: .destructive) { Task { await model.decide(s, approved: false) } }
        } else if let q = s.question, q.questions.count == 1, let query = q.questions.first, !query.multiple {
            Section(query.question) {
                ForEach(Array(query.options.enumerated()), id: \.offset) { i, option in
                    Button(option.recommended ? "\(option.title) (suggested)" : option.title) {
                        Task { await model.answer(s, option: i) }
                    }
                }
            }
        } else if s.question != nil {
            NavigationLink(value: s.id) { Label("Open to answer", systemImage: "questionmark.bubble") }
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
        // a fixed status column beside both lines, so text stays aligned
        // as states change; idle leaves it empty.
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            StatusGlyph(status: session.status)
            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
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

/// A session's state by shape as well as color: running pulses, a
/// raised hand waits for approval, a question mark for an answer.
struct StatusGlyph: View {
    let status: String
    @ScaledMetric(relativeTo: .body) private var width = 14.0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            switch status {
            case "running", "provisioning":
                Image(systemName: "circle.fill")
                    .font(.system(size: width * 0.55))
                    .foregroundStyle(Theme.running)
                    .symbolEffect(.pulse, options: .repeating, isActive: !reduceMotion)
            case "approval":
                Image(systemName: "hand.raised.fill").foregroundStyle(Theme.waiting)
            case "question":
                Image(systemName: "questionmark.circle.fill").foregroundStyle(Theme.waiting)
            default:
                Color.clear.frame(height: 1)
            }
        }
        .font(.footnote)
        .frame(width: width)
        .accessibilityLabel(label)
    }

    private var label: String {
        switch status {
        case "running", "provisioning": "Running"
        case "approval": "Waiting for approval"
        case "question": "Has a question"
        default: ""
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

/// The long-press preview: what the session waits for, or what it does.
struct SessionPeek: View {
    let session: SessionInfo

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                StatusGlyph(status: session.status)
                Text(session.displayTitle)
                    .font(.headline)
                    .lineLimit(2)
            }
            if let approval = session.approval {
                Text("Wants to use \(approval.tool)")
                    .font(.subheadline.weight(.medium))
                Text(approval.effect)
                    .font(.callout.monospaced())
                    .foregroundStyle(.secondary)
                    .lineLimit(6)
            } else if let question = session.question {
                ForEach(Array(question.questions.enumerated()), id: \.offset) { _, query in
                    Text(inlineMarkdown(query.question))
                        .font(.subheadline.weight(.medium))
                    if !query.hint.isEmpty {
                        Text(query.hint).font(.footnote).foregroundStyle(.secondary)
                    }
                }
            } else {
                Text(session.status == "running" && !session.activity.isEmpty
                    ? session.activity.sentenceCased : session.place)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(16)
        .frame(width: 320, alignment: .leading)
    }
}
