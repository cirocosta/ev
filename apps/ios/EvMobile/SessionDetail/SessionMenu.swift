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
            Text("A turn is under way. Archiving stops it.")
        }
    }

    /// Archives the session and leaves it. A refusal keeps the page open
    /// with the reason; a session that closed with a problem is left all
    /// the same, and the list says what the problem was.
    private func archive(stoppingTurn: Bool) {
        guard !archiving else { return }
        archiving = true
        Task {
            defer { archiving = false }
            do {
                switch try await model.client.archive(model.id, stoppingTurn: stoppingTurn) {
                case .wouldStopTurn:
                    // a turn is under way, running or waiting on a person: ask.
                    confirming = true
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

    private func leave(problem: String?) {
        sessions?.archived(SessionRef(server: model.client.endpoint.baseURL, id: model.id), problem: problem)
        dismiss()
    }
}
