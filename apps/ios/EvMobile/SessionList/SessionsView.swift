import EvKit
import SwiftUI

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
