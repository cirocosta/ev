import EvKit
import SwiftUI

extension SessionInfo {
    /// Whether the list of `scope` shows this session.
    func within(_ scope: Scope) -> Bool {
        switch scope {
        case .all: true
        // an assistant is in no such list: it is apart from the sessions.
        case let .label(label): assistant == nil && labels.contains(label)
        case .unlabeled: assistant == nil && labels.isEmpty
        case let .machine(url): server == url
        }
    }

    /// Whether a search for `query`, trimmed and not empty, finds it.
    func matches(_ query: String) -> Bool {
        displayTitle.localizedCaseInsensitiveContains(query) || cwd.localizedCaseInsensitiveContains(query)
            || labels.contains { $0.description.utf8.elementsEqual(query.utf8) }
    }
}

struct SessionSections {
    var needs: [SessionInfo] = []
    var running: [SessionInfo] = []
    var rest: [SessionInfo] = []

    var isEmpty: Bool {
        needs.isEmpty && running.isEmpty && rest.isEmpty
    }
}

extension [SessionInfo] {
    /// The rows a list shows for its scope and query, in section order.
    func sections(in scope: Scope, query: String) -> SessionSections {
        let q = query.trimmingCharacters(in: .whitespaces)
        var sections = SessionSections()
        for row in self where row.within(scope) && (q.isEmpty || row.matches(q)) {
            if row.needsAttention {
                sections.needs.append(row)
            } else if row.isAtWork {
                sections.running.append(row)
            } else {
                sections.rest.append(row)
            }
        }
        return sections
    }
}

/// What a list shows in place of rows, from the scope it shows (#1544):
/// an empty label or machine is not an empty fleet, and a search that
/// finds nothing is not a scope without sessions.
enum Placeholder: Equatable {
    case loading
    /// No machine answered; or, for a machine's own list, that machine
    /// did not, and it has nothing kept to show.
    case unreachable(machine: URL?, why: ErrorText)
    /// The scope has no session; `aside` names machines that did not answer.
    case empty(aside: ErrorText?)
    case noMatches
}

extension SessionsModel {
    /// How many sessions the list of `scope` shows, from the counts kept
    /// as the sessions change: no scan of the fleet.
    func count(in scope: Scope) -> Int {
        switch scope {
        case .all: sessions.count
        case let .label(label): labelCounts.first { $0.label == label }?.sessions ?? 0
        case .unlabeled: unlabeledCount
        case let .machine(url): machineCounts[url] ?? 0
        }
    }

    /// The list's subtitle: how its sessions stand, from rows that were
    /// read. A machine that stopped answering shows its last rows, and
    /// says that rather than "All quiet" (#1544).
    func subtitle(for scope: Scope) -> String {
        // an assistant somebody opened is something to speak of too.
        guard count(in: scope) > 0 || assistants(in: scope).contains(where: { $0.session != nil }) else { return "" }
        if case let .machine(url) = scope, let machine = machines.first(where: { $0.id == url }),
           machine.error != nil
        {
            guard let seen = machine.lastSeen else { return "Not answering" }
            return "Not answering since \(seen.formatted(date: .omitted, time: .shortened))"
        }
        var needs = 0
        var runs = 0
        for session in sessions + assistantSessions.values where session.within(scope) {
            if session.needsAttention {
                needs += 1
            } else if session.isAtWork {
                runs += 1
            }
        }
        switch (needs, runs) {
        case (0, 0): return "All quiet"
        case (0, _): return "\(runs) running"
        case (_, 0): return needsYou(needs)
        default: return "\(needsYou(needs)) · \(runs) running"
        }
    }

    /// Why what `scope` shows may be missing sessions: its machine's error
    /// for a machine's list, every failing machine's otherwise.
    func error(for scope: Scope) -> ErrorText? {
        guard case let .machine(url) = scope else { return error }
        return machines.first { $0.id == url }?.error
    }

    /// The list of `scope` in place of rows; nil when it has rows to show.
    /// `searching` says a query is typed, and `hasMatches` whether the
    /// list's own projection of scope and search kept any row: the
    /// matching is the list's, done once, not again here.
    func placeholder(for scope: Scope, searching: Bool, hasMatches: Bool) -> Placeholder? {
        guard loaded else { return .loading }
        if count(in: scope) > 0 {
            return searching && !hasMatches ? .noMatches : nil
        }
        if case let .machine(url) = scope {
            // one machine's list speaks of that machine only, and does not
            // fall back to another's.
            if let why = machines.first(where: { $0.id == url })?.error {
                return .unreachable(machine: url, why: why)
            }
            return snapshots[url] != nil ? .empty(aside: nil) : .loading
        }
        switch reach {
        case .waiting: return .loading
        case .none: return .unreachable(machine: nil, why: error ?? ErrorText(summary: ""))
        case .some: return .empty(aside: error)
        }
    }
}

/// What a list of sessions shows in place of rows (see `Placeholder`).
struct ScopePlaceholder: View {
    let model: SessionsModel
    let scope: Scope
    /// The scope's name, as the list's title gives it.
    let title: String
    let query: String
    /// Whether the list's projection of scope and search kept any row.
    let hasMatches: Bool
    /// Starts a session in this scope: with its label, or on its machine.
    let new: () -> Void

    var body: some View {
        // as it is while it fits; at the largest sizes it scrolls, rather
        // than push its symbol and title under the bar.
        ViewThatFits(in: .vertical) {
            state
            ScrollView { state }
        }
    }

    @ViewBuilder private var state: some View {
        let searching = !query.trimmingCharacters(in: .whitespaces).isEmpty
        switch model.placeholder(for: scope, searching: searching, hasMatches: hasMatches) {
        case .loading?:
            ProgressView()
        case let .unreachable(machine, why)?:
            // no session because the machine did not answer: that, and not
            // "no sessions", which would be a guess. a machine's own list
            // offers no other machine in its place.
            ContentUnavailableView {
                Label(
                    machine == nil ? "Can’t reach your machines" : "Can’t reach this machine",
                    systemImage: "wifi.exclamationmark"
                )
            } description: {
                Text(why.summary).foregroundStyle(Theme.inkDim).errorDetail(why)
            } actions: {
                // plain: filled is for what creates something.
                Button("Try Again") { Task { await model.refresh(only: machine) } }
            }
        case let .empty(aside)?:
            ContentUnavailableView {
                Label(
                    // its machine's assistant is above, and it is a session.
                    model.assistants(in: scope).isEmpty ? "No sessions here" : "No other sessions",
                    systemImage: "bubble.left.and.text.bubble.right"
                )
            } description: {
                // the palette's quiet text, not the system's gray.
                Text(emptyDescription).foregroundStyle(Theme.inkDim)
                // a machine that did not answer does not close the ones
                // that did: it is named, and a session can start elsewhere.
                if let aside {
                    // an aside to the page, not its message.
                    Text(aside.summary).font(.footnote).foregroundStyle(Theme.failed).errorDetail(aside)
                }
            } actions: {
                Button(action: new) {
                    Text("New Session").foregroundStyle(Theme.onAccent)
                }
                .buttonStyle(.glassProminent)
            }
        case .noMatches?:
            // a search that finds nothing says so: the scope has sessions.
            ContentUnavailableView {
                Label("No matching sessions", systemImage: "magnifyingglass")
            } description: {
                Text(noMatchDescription).foregroundStyle(Theme.inkDim)
            }
        case nil:
            EmptyView()
        }
    }

    private var emptyDescription: String {
        switch scope {
        case .all: "Start one here or from the ev CLI."
        case .label: "No session has the label \(title)."
        case .unlabeled: "Every session has a label."
        case .machine: "\(title) has no sessions. Start one on it here or from the ev CLI."
        }
    }

    private var noMatchDescription: String {
        let q = query.trimmingCharacters(in: .whitespaces)
        if case .all = scope {
            return "No session matches “\(q)”."
        }
        return "No session in \(title) matches “\(q)”."
    }
}

/// Above rows that may be old, why: on a machine's own list, that these
/// are its last, and a way to ask again; elsewhere, which machines did
/// not answer.
struct Unanswered: View {
    let model: SessionsModel
    let scope: Scope
    let error: ErrorText

    var body: some View {
        if case let .machine(url) = scope {
            VStack(alignment: .leading, spacing: Space.tight) {
                Label("Can’t reach this machine", systemImage: "wifi.exclamationmark")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(Theme.failed)
                Text(lastSeen(url))
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                Button("Try Again") { Task { await model.refresh(only: url) } }
                    .font(.footnote.weight(.semibold))
                    .buttonStyle(.borderless)
                    .frame(minHeight: 44)
            }
            .listRowBackground(Color.clear)
        } else {
            Label(error.summary, systemImage: "wifi.exclamationmark")
                .font(.footnote)
                // an error is not a session that needs you.
                .foregroundStyle(Theme.failed)
                .listRowBackground(Color.clear)
                .errorDetail(error)
        }
    }

    private func lastSeen(_ url: URL) -> String {
        guard let seen = model.machines.first(where: { $0.id == url })?.lastSeen else {
            return "These are its sessions from before it stopped answering."
        }
        return "These are its sessions as of \(seen.formatted(date: .omitted, time: .shortened))."
    }
}
