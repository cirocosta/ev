import EvKit
import SwiftUI

/// The sessions with a label, of a machine, or all of them.
struct SessionsView: View {
    let model: SessionsModel
    let scope: Scope
    let new: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var search = ""
    /// Whether the list rests; the order is released a moment after.
    @State private var settled = true
    /// A row's archive that would stop a turn: the person is asked first.
    @State private var asking: Asking?
    /// A row's archive that subagents block: the person is asked to let it
    /// stop them, for that session.
    @State private var blocked: Blocked?
    /// Rows picked to archive together, while selecting (see `BulkSelect`).
    @State private var bulk = BulkSelection()

    /// A session whose archive running subagents block, the subagents to
    /// stop with it, and the turn the person agreed to stop, if any.
    struct Blocked {
        let session: SessionInfo
        let stop: StopChildren
        let turn: String?
    }

    /// The session whose archive waits on the person, the turn they are
    /// asked to let it stop, and whether that turn replaced one they saw.
    struct Asking: Identifiable {
        let session: SessionInfo
        let turn: String
        var movedOn = false
        var id: String {
            "\(session.id)#\(turn)"
        }
    }

    var body: some View {
        // from the scope shown, not the fleet: one machine's or label's
        // list can be empty while others are full (#1544).
        let count = model.count(in: scope)
        // search stays while a query is typed, so an update that empties
        // the scope does not take the field and its words away.
        let searchable = model.loaded && (count > 0 || !search.isEmpty)
        // one projection of scope and search, before rows go by day: the
        // sections, Select and the empty state all read it (#1544).
        let shown = model.sessions.sections(in: scope, query: search)
        let clients = Dictionary(model.machines.map { ($0.id, $0.client) }, uniquingKeysWith: { first, _ in first })
        let hasMatches = !shown.isEmpty
        // a selection only while picking: a list that holds one at rest
        // took the first Back after any sheet on the session it opened.
        List(selection: bulk.selecting ? Bindable(bulk).picked : nil) {
            if !bulk.selecting, case let .machine(url) = scope,
               let index = model.machines.firstIndex(where: { $0.id == url })
            {
                MachineCard(machine: model.machines[index], name: model.label(index))
                    .listRowBackground(Color.clear)
                    .summaryRowInsets()
            }
            if bulk.selecting {
                Text("Only idle sessions can be archived together. Open one that is working to archive it.")
                    .font(.footnote).foregroundStyle(Theme.inkDim).listRowBackground(Color.clear)
            }
            // above sessions that did load; with none, the page itself
            // says what is wrong (see `ScopePlaceholder`).
            if let error = model.error(for: scope), count > 0 {
                Unanswered(model: model, scope: scope, error: error)
            }
            if let failure = model.failure {
                // what a person did and did not go through: said as that,
                // and theirs to dismiss.
                Button {
                    withAnimation(Motion.arrive(reduceMotion)) { model.failure = nil }
                } label: {
                    Label(failure.summary, systemImage: "exclamationmark.triangle.fill")
                        .font(.footnote)
                        .foregroundStyle(Theme.failed)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.plain)
                .listRowBackground(Color.clear)
                .errorDetail(failure, hint: "Dismisses this message")
            }
            // before the sessions, which come and go: not what a search is for.
            if !bulk.selecting, search.isEmpty {
                Assistants(model: model, scope: scope)
            }
            // live sessions get the weight Mail gives unread mail, without a dot.
            section("Needs you", shown.needs, clients: clients, prominent: true)
            section("Running", shown.running, clients: clients, prominent: true)
            // by day, as Mail and Messages date what is behind you.
            let rest = Days().sections(of: shown.rest)
            section("Today", rest.today, clients: clients)
            section("Yesterday", rest.yesterday, clients: clients)
            section("Earlier", rest.earlier, clients: clients)
        }
        .listStyle(.plain)
        .listSectionSpacing(Space.card)
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .animation(Motion.toggle(reduceMotion), value: model.sessions.map(\.ref))
        .onScrollPhaseChange { _, phase in
            if phase != .idle {
                model.holdingOrder = true
            }
            settled = phase == .idle
        }
        // a moment after the list settles, let it reorder. the wait belongs
        // to the phase: a second flick cancels it, so rows never re-sort
        // under a moving finger.
        .task(id: settled) {
            guard settled, await (try? Task.sleep(for: .seconds(1.5))) != nil else { return }
            model.holdingOrder = false
        }
        // leaving cancels the wait too; a list off screen holds nothing.
        .onDisappear {
            settled = true
            model.holdingOrder = false
        }
        .sensoryFeedback(.warning, trigger: model.waiting) { old, new in new > old }
        .overlay {
            ScopePlaceholder(model: model, scope: scope, title: title, query: search, hasMatches: hasMatches, new: new)
        }
        .modifier(SearchWhen(searchable, text: $search))
        .navigationTitle(title)
        // the bottom search field need not share the large title's scroll transition.
        .navigationBarTitleDisplayMode(.inline)
        // "all quiet" is a claim about sessions that were read: not made
        // while there are none to speak of.
        .navigationSubtitle(model.subtitle(for: scope))
        .refreshable { await model.refresh() }
        .confirmationDialog(
            "Archive this session?", isPresented: Binding { asking != nil } set: {
                if !$0 {
                    asking = nil
                }
            },
            titleVisibility: .visible, presenting: asking
        ) { ask in
            Button("Stop Turn and Archive") { Task { await archive(ask.session, stopping: ask.turn) } }
            Button("Cancel", role: .cancel) {}
        } message: { ask in
            Text(
                ask.movedOn
                    ? "Another turn started since you looked. Archiving stops it."
                    : "A turn is under way. Archiving stops it."
            )
        }
        .confirmationDialog(
            "Stop subagents and archive?", isPresented: Binding { blocked != nil } set: {
                if !$0 {
                    blocked = nil
                }
            },
            titleVisibility: .visible
        ) {
            if let blocked {
                Button("Stop \(SessionMenu.count(blocked.stop.children.count)) and Archive", role: .destructive) {
                    Task { await archive(blocked.session, stopping: blocked.turn, children: blocked.stop) }
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            if let blocked {
                Text(SessionMenu.blockedMessage(blocked.stop.children.count))
            }
        }
        .modifier(BulkSelect(model: model, sections: shown, bulk: bulk))
        .modifier(MeasuredList {
            let shown = model.attention + model.running + model.rest
            return shown.first.flatMap { top in shown.last.map { (top.ref, $0.ref) } }
        })
        .toolbar {
            // compose sits beside search at the bottom, under the thumb, as
            // in Mail; the top bar is left to back and the title. with no
            // session there is nothing to search, and the page's own
            // button starts one.
            if searchable, !bulk.selecting {
                DefaultToolbarItem(kind: .search, placement: .bottomBar)
                ToolbarSpacer(.flexible, placement: .bottomBar)
                ToolbarItem(placement: .bottomBar) {
                    Button("New Session", systemImage: "square.and.pencil", action: new)
                }
            }
        }
    }

    /// A row's Archive, from its swipe, full swipe or menu: a turn already
    /// seen under way is asked about at once; otherwise the machine is.
    private func archive(_ s: SessionInfo) {
        if s.hasActiveTurn {
            asking = Asking(session: s, turn: s.turn)
        } else {
            Task { await archive(s, stopping: nil) }
        }
    }

    /// Archives `s`, stopping only the turn `stopping` names when the
    /// person agreed to one; a turn found under way, or one that moved
    /// meanwhile, is asked about again.
    private func archive(_ s: SessionInfo, stopping turn: String?, children: StopChildren? = nil) async {
        switch await model.archive(s, stoppingTurn: turn != nil, turn: turn, stopping: children) {
        case let .wouldStopTurn(now)?:
            asking = Asking(session: s, turn: now)
        case .turnMoved?:
            await model.refresh()
            // asked again only about the same life of the session.
            if let now = model.sessions.first(where: { $0.ref == s.ref }), now.incarnation == s.incarnation,
               now.hasActiveTurn
            {
                asking = Asking(session: now, turn: now.turn, movedOn: true)
            } else {
                model.failure = "Not archived: the session changed. Try again."
            }
        case .replaced?:
            model.failure = ErrorText(summary: SessionMenu.replacedMessage)
            await model.refresh()
        case let .childrenRunning(running, incarnation, agreed)?:
            if incarnation.isEmpty || running.isEmpty {
                model.failure = ErrorText(summary: SessionMenu.legacyMessage(running.count))
            } else {
                blocked = Blocked(
                    session: s,
                    stop: StopChildren(incarnation: incarnation, children: running.map(\.id)),
                    // the turn this attempt agreed to stop; none for an
                    // idle session, which confirms with the idle precondition.
                    turn: agreed.isEmpty ? nil : agreed
                )
            }
        default:
            break
        }
    }

    private var title: String {
        switch scope {
        case .all: "All Sessions"
        case let .label(label): label.name
        case .unlabeled: "Unlabeled"
        case let .machine(url):
            model.machines.firstIndex { $0.id == url }.map(model.label) ?? "Machine"
        }
    }

    private var isMachineScope: Bool {
        if case .machine = scope {
            true
        } else {
            false
        }
    }

    @ViewBuilder
    private func section(
        _ title: String,
        _ list: [SessionInfo],
        clients: [URL: EvClient],
        prominent: Bool = false
    ) -> some View {
        if !list.isEmpty {
            Section {
                // ids repeat across machines; the server makes a row unique.
                ForEach(list, id: \.ref) { s in
                    let client = s.server.flatMap { clients[$0] }
                    NavigationLink(value: s.ref) {
                        // a machine's own list need not repeat its name.
                        SessionRow(
                            session: s,
                            showsMachine: !isMachineScope && model.machines.count > 1,
                            prominent: prominent
                        )
                        // titles change as the server relabels a session;
                        // a test finds its row by what does not.
                        .accessibilityIdentifier("session-\(s.id)")
                    }
                    .navigationLinkIndicatorVisibility(.hidden)
                    .listRowBackground(Color.clear)
                    .summaryRowInsets()
                    .listRowSeparator(.hidden, edges: .top)
                    .listRowSeparatorTint(Theme.border, edges: .bottom)
                    .tag(s.pickTag)
                    .selectionDisabled(!s.pickable || bulk.working)
                    .contextMenu {
                        decisions(for: s)
                        if s.status == "running" {
                            Button("Stop Turn", systemImage: "stop.circle", role: .destructive) {
                                Task { await model.interrupt(s, client: client) }
                            }
                        }
                        Button("Copy Session ID", systemImage: "doc.on.doc") {
                            UIPasteboard.general.string = s.id
                        }
                        // a swipe is a shortcut: the menu offers it too.
                        Section {
                            Button("Archive", systemImage: "archivebox") { archive(s) }
                        }
                    } preview: {
                        SessionPeek(session: s)
                    }
                    .swipeActions(edge: .trailing) {
                        // Archive preserves conversation history, but discards
                        // EV-owned workspace files.
                        Button("Archive", systemImage: "archivebox") { archive(s) }
                            .tint(.indigo)
                    }
                }
            } header: {
                // the palette's quiet text: the system's header gray falls
                // short of the contrast small text needs on this paper.
                Text(title)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(Theme.inkDim)
                    .textCase(nil)
                    .listRowInsets(EdgeInsets(top: 8, leading: Space.card, bottom: 4, trailing: Space.card))
            }
            .listSectionSeparator(.hidden)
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
            NavigationLink(value: s.ref) {
                Label("Open to Answer", systemImage: "questionmark.bubble")
            }
        }
    }
}

/// Search, only where there is something to search: a field offered over
/// an empty page is a promise the page cannot keep.
private struct SearchWhen: ViewModifier {
    let shown: Bool
    @Binding var text: String

    init(_ shown: Bool, text: Binding<String>) {
        self.shown = shown
        _text = text
    }

    func body(content: Content) -> some View {
        if shown {
            content
                .searchable(text: $text, prompt: "Search sessions")
                .searchToolbarBehavior(.minimize)
                .searchPresentationToolbarBehavior(.avoidHidingContent)
        } else {
            content
        }
    }
}
