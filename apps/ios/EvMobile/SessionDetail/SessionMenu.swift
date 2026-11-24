import EvKit
import SwiftUI

/// The session's one menu: what can be done with it, then what it is.
struct SessionMenu: View {
    let model: SessionModel
    /// Opens the rename sheet, which hangs on the page: a menu is gone
    /// once it is tapped.
    let rename: () -> Void
    @Environment(\.dismiss) private var dismiss
    /// The lists the session is shown in; none in a fixture.
    @Environment(SessionsModel.self) private var sessions: SessionsModel?
    /// Archiving would stop a turn: the person is asked first.
    @State private var confirming = false
    @State private var archiving = false
    /// The turn the person is asked to let the archive stop.
    @State private var agreedTurn: String?
    /// The turn changed after the person was asked: the question says so.
    @State private var movedOn = false
    /// Subagents still run: the person is asked to let the archive stop
    /// them, and how many there are.
    @State private var blockers: StopChildren?

    var body: some View {
        Menu {
            // what is done with the thread: its name, then putting it
            // away, then the one act that is red, last. the title is
            // known once the session's entry is.
            if model.info != nil {
                Button("Rename", systemImage: "pencil", action: rename)
            }
            // as in the list: archiving destroys nothing, so it is not red.
            Button("Archive", systemImage: "archivebox") {
                // a turn already seen running is asked about at once; the
                // server is asked again either way before anything stops.
                if model.state.isRunning {
                    agreedTurn = model.info?.turn
                    movedOn = false
                    confirming = true
                } else {
                    archive(stoppingTurn: false)
                }
            }
            .disabled(archiving)
            if model.state.isRunning {
                Button("Stop Turn", systemImage: "stop.circle", role: .destructive) {
                    Task { await model.interrupt() }
                }
            }
            // one menu for the session: a second one beside it, under the
            // title, was two places to look for one thing.
            SessionDetails(model: model)
        } label: {
            Image(systemName: "ellipsis")
        }
        // found by tests, whatever the system calls the glyph.
        .accessibilityIdentifier("session-menu")
        .confirmationDialog("Archive this session?", isPresented: $confirming, titleVisibility: .visible) {
            Button("Stop Turn and Archive") { archive(stoppingTurn: true) }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(movedOn
                ? "Another turn started since you looked. Archiving stops it."
                : "A turn is under way. Archiving stops it.")
        }
        .confirmationDialog(
            "Stop subagents and archive?", isPresented: Binding { blockers != nil } set: {
                if !$0 {
                    blockers = nil
                }
            },
            titleVisibility: .visible, presenting: blockers
        ) { stop in
            Button("Stop \(SessionMenu.count(stop.children.count)) and Archive", role: .destructive) {
                archive(stoppingTurn: agreedTurn != nil, children: stop)
            }
            Button("Cancel", role: .cancel) {}
        } message: { stop in
            Text(SessionMenu.blockedMessage(stop.children.count))
        }
    }

    /// Why an archive asks to stop subagents first.
    nonisolated static func blockedMessage(_ n: Int) -> String {
        "\(count(n).capitalized) still running. Archiving stops them first."
    }

    /// "1 subagent", "3 subagents".
    nonisolated static func count(_ n: Int) -> String {
        n == 1 ? "1 subagent" : "\(n) subagents"
    }

    /// Archives the session and leaves it. A refusal keeps the page open
    /// with the reason; a session that closed with a problem is left all
    /// the same, and the list says what the problem was.
    private func archive(stoppingTurn: Bool, children: StopChildren? = nil) {
        guard !archiving else { return }
        archiving = true
        Task {
            defer { archiving = false }
            do {
                let outcome = try await model.client.archive(
                    model.id, stoppingTurn: stoppingTurn, turn: agreedTurn, guards: guards, stopping: children
                )
                switch outcome {
                case let .wouldStopTurn(turn):
                    // a turn is under way, running or waiting on a person: ask.
                    agreedTurn = turn
                    movedOn = false
                    confirming = true
                case .turnMoved:
                    // nothing was archived: ask again about the turn there now.
                    await model.refreshInfo()
                    if let info = model.info, info.hasActiveTurn {
                        agreedTurn = info.turn
                        movedOn = true
                        confirming = true
                    } else {
                        agreedTurn = nil
                        model.error = "Not archived: the session changed. Try again."
                    }
                case let .childrenRunning(running, incarnation):
                    // nothing was archived: ask to stop them with it, or say
                    // why that cannot be offered for an older session.
                    if incarnation.isEmpty || running.isEmpty {
                        model.error = "\(Self.count(max(running.count, 1)).capitalized) still running. " +
                            "Stop them from this session first, then archive."
                    } else {
                        blockers = StopChildren(incarnation: incarnation, children: running.map(\.id))
                    }
                case .done:
                    leave(problem: nil)
                case let .doneWith(problem):
                    leave(problem: problem)
                }
            } catch {
                model.error = "Could not archive the session: \(error.localizedDescription)"
                // how the session stands now, before anything is tried again.
                await model.refreshInfo()
            }
        }
    }

    /// The session's machine checks an archive's turn under its lock; nil
    /// while that is not known, so the archive asks the machine first.
    private var guards: Bool? {
        sessions?.guards(for: model.client.endpoint.baseURL)
    }

    private func leave(problem: String?) {
        sessions?.archived(SessionRef(server: model.client.endpoint.baseURL, id: model.id), problem: problem)
        dismiss()
    }
}
